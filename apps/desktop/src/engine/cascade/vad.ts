// Voice activity detection for the cascade path: 16 kHz mono PCM16 in, whole utterances out.
// Pure: no timers, no globals. Time is counted in samples that went through push().
// Loudness alone is not enough: speech must also have pitch, which key clicks and fans do not.

export interface VadOptions {
  sampleRate?: number;
  /** Audio kept from before the speech started. */
  preRollMs?: number;
  /** Silence that may be the end: the audio so far is offered through pause(). */
  pauseMs?: number;
  /** Silence that ends an utterance. */
  silenceMs?: number;
  /** Shorter bursts are clicks, keys or a cough: ignored. */
  minSpeechMs?: number;
  /** An utterance is cut and delivered at this length. */
  maxMs?: number;
  /** RMS (0..32767) below which nothing is ever speech. */
  minRms?: number;
  /** Threshold in dBFS (e.g. -42) used when minRms is not specified. */
  vadThresholdDb?: number;
}

export interface VadEvents {
  speaking(on: boolean): void;
  utterance(pcm: Int16Array, silenceMs?: number): void;
  /** Quiet for pauseMs. The same audio comes again in utterance() unless resume() comes first. */
  pause?(pcm: Int16Array): void;
  /** The user went on talking after a pause(). */
  resume?(): void;
}

export interface Vad {
  push(pcm: Int16Array): void;
  /** Deliver now: the words so far are already a full command. */
  end(): void;
  /** Adjust trailing silence required before closing an utterance (for incomplete clauses). */
  setSilenceMs(ms: number): void;
  /** The last sound had no words in it. After two in a row the same loudness no longer triggers for a while. */
  rejected(pcm: Int16Array): void;
  /** Words were understood: forget what rejected() learned. */
  accepted(): void;
  /** Drop whatever is being collected (mute, session end). */
  reset(): void;
  readonly speaking: boolean;
  /** How long it has been quiet since the last word of an utterance still open. */
  readonly quietMs: number;
  readonly noiseFloor: number;
}

const FRAME_MS = 20;
/** Autocorrelation peak that counts as pitch. Voices sit near 0.9, clicks and hiss under 0.4. */
const PITCHED = 0.45;
/** Loudest the learned threshold may get, so a normal voice always passes. */
const LEARNED_MAX = 650;

export function dbToRms(db: number): number {
  const clamped = Math.max(-70, Math.min(-10, db));
  return Math.max(20, Math.min(12000, Math.round(32768 * 10 ** (clamped / 20))));
}

function rms(samples: Int16Array): number {
  let sum = 0;
  for (let i = 0; i < samples.length; i++) {
    const s = samples[i] ?? 0;
    sum += s * s;
  }
  return Math.sqrt(sum / Math.max(1, samples.length));
}

/** 0..1: how periodic the sound is between 70 and 400 Hz. */
export function pitchiness(samples: Int16Array, rate = 16000): number {
  const step = Math.max(1, Math.round(rate / 8000));
  const n = Math.floor(samples.length / step);
  const x = new Float32Array(n);
  let mean = 0;
  for (let i = 0; i < n; i++) {
    let sum = 0;
    for (let k = 0; k < step; k++) sum += samples[i * step + k] ?? 0;
    x[i] = sum / step;
    mean += x[i]! / n;
  }
  for (let i = 0; i < n; i++) x[i]! -= mean;
  const low = Math.floor(8000 / 400);
  const high = Math.min(Math.ceil(8000 / 70), Math.floor(n * 0.7));
  let best = 0;
  for (let lag = low; lag <= high; lag++) {
    let cross = 0;
    let a = 0;
    let b = 0;
    for (let i = 0; i + lag < n; i++) {
      const p = x[i]!;
      const q = x[i + lag]!;
      cross += p * q;
      a += p * p;
      b += q * q;
    }
    const score = cross / Math.sqrt(a * b + 1);
    if (score > best) best = score;
  }
  return best;
}

/** 0..1: the share of adjacent samples that cross zero. */
export function zeroCrossingRate(samples: Int16Array): number {
  if (samples.length < 2) return 0;
  let crossings = 0;
  for (let i = 1; i < samples.length; i++) {
    const previous = samples[i - 1] ?? 0;
    const current = samples[i] ?? 0;
    if ((previous < 0 && current >= 0) || (previous >= 0 && current < 0)) crossings++;
  }
  return crossings / (samples.length - 1);
}

export function createVad(events: VadEvents, options: VadOptions = {}): Vad {
  const rate = options.sampleRate ?? 16000;
  const frame = Math.round((rate * FRAME_MS) / 1000);
  const preRollFrames = Math.ceil((options.preRollMs ?? 420) / FRAME_MS);
  const pauseFrames = Math.ceil((options.pauseMs ?? 400) / FRAME_MS);
  let silenceFrames = Math.ceil((options.silenceMs ?? 650) / FRAME_MS);
  const minSpeechFrames = Math.ceil((options.minSpeechMs ?? 140) / FRAME_MS);
  const minPitchedFrames = Math.ceil(minSpeechFrames * 0.5);
  const maxFrames = Math.floor((options.maxMs ?? 30000) / FRAME_MS);
  const minRms =
    options.minRms ??
    (typeof options.vadThresholdDb === "number" && Number.isFinite(options.vadThresholdDb)
      ? dbToRms(options.vadThresholdDb)
      : 130);
  /** A candidate that stays quiet this long before reaching minSpeech was a click. */
  const candidateGapFrames = Math.ceil(240 / FRAME_MS);
  /** Loud sound without pitch keeps an utterance open only this long: "s", "ch", not a keyboard. */
  const hissFrames = Math.ceil(450 / FRAME_MS);
  /** Silence kept at the end so the last syllable is not clipped. */
  const tailFrames = Math.ceil(280 / FRAME_MS);

  let pending = new Int16Array(0);
  let before: Int16Array = new Int16Array(frame);
  let floor = minRms / 3;
  let learned = 0;
  let rejections = 0;
  let state: "idle" | "candidate" | "speech" = "idle";
  let preRoll: Int16Array[] = [];
  let collected: Int16Array[] = [];
  let voiced = 0;
  let pitched = 0;
  let sincePitch = 0;
  let quiet = 0;
  let paused = false;
  let blip = false;
  const recent: number[] = [];

  function toIdle(): void {
    state = "idle";
    collected = [];
    voiced = 0;
    pitched = 0;
    sincePitch = 0;
    quiet = 0;
    paused = false;
    blip = false;
  }

  function audio(): Int16Array {
    const keep = collected.length - Math.max(0, quiet - tailFrames);
    const parts = collected.slice(0, Math.max(1, keep));
    const out = new Int16Array(parts.length * frame);
    parts.forEach((part, i) => out.set(part, i * frame));
    return out;
  }

  function deliver(): void {
    const out = audio();
    const wasSpeech = state === "speech";
    const silenceMs = quiet * FRAME_MS;
    toIdle();
    preRoll = [];
    if (wasSpeech) {
      events.speaking(false);
      events.utterance(out, silenceMs);
    }
  }

  function step(samples: Int16Array): void {
    const level = rms(samples);
    const threshold = Math.max(minRms, floor * 3, learned);
    const loud = level > threshold;
    learned = learned > 1 ? learned * 0.9975 : 0;

    let tonal = false;
    let zcr = 0;
    if (loud) {
      const pair = new Int16Array(frame * 2);
      pair.set(before, 0);
      pair.set(samples, frame);
      tonal = pitchiness(pair, rate) >= PITCHED;
      zcr = zeroCrossingRate(samples);
    }
    before = samples;

    // The floor falls fast and rises slowly while quiet. Under sound it follows the quietest
    // moment of the last second: speech has gaps between words that reach the room noise, a fan
    // that just turned on does not, so the fan becomes the new floor and speech never does.
    // Digital silence (muted, or a Windows voice is playing) says nothing about the room.
    if (level > 0) {
      recent.push(level);
      if (recent.length > 50) recent.shift();
      if (level < floor) floor += (level - floor) * 0.25;
      else if (!loud) floor += (level - floor) * 0.05;
      else if (state !== "idle" && recent.length === 50) {
        const lowest = Math.min(...recent);
        if (lowest > floor) floor += (lowest - floor) * 0.02;
      }
    }

    if (state === "idle") {
      if (!loud) {
        preRoll.push(samples);
        if (preRoll.length > preRollFrames) preRoll.shift();
        return;
      }
      state = "candidate";
      collected = [...preRoll, samples];
      preRoll = [];
      voiced = 1;
      pitched = tonal ? 1 : 0;
      quiet = 0;
      return;
    }

    collected.push(samples);
    sincePitch = tonal ? 0 : sincePitch + 1;
    if (loud && (state === "candidate" || tonal || sincePitch <= hissFrames || (zcr >= 0.02 && zcr <= 0.35))) {
      voiced++;
      if (tonal) pitched++;
      // One loud frame in a pause is a click: going on takes a second one.
      if (paused && !blip) blip = true;
      else {
        blip = false;
        quiet = 0;
        if (paused) {
          paused = false;
          events.resume?.();
        }
      }
    } else {
      quiet += blip ? 2 : 1;
      blip = false;
    }

    if (state === "candidate") {
      if (voiced >= minSpeechFrames && pitched >= minPitchedFrames) {
        state = "speech";
        events.speaking(true);
      } else if (quiet >= candidateGapFrames) {
        // A click: keep its tail as pre-roll for whatever comes next.
        const tail = collected.slice(-preRollFrames);
        toIdle();
        preRoll = tail;
      } else if (collected.length > 100) {
        // Two seconds of sound without pitch: only the newest part can belong to a word.
        collected = collected.slice(-preRollFrames);
        voiced = 0;
        pitched = 0;
      }
      return;
    }

    if (quiet >= silenceFrames || collected.length >= maxFrames) deliver();
    else if (quiet >= pauseFrames && !paused) {
      paused = true;
      events.pause?.(audio());
    }
  }

  return {
    push(pcm: Int16Array): void {
      let data = pcm;
      if (pending.length > 0) {
        data = new Int16Array(pending.length + pcm.length);
        data.set(pending, 0);
        data.set(pcm, pending.length);
      }
      let offset = 0;
      while (data.length - offset >= frame) {
        step(data.slice(offset, offset + frame));
        offset += frame;
      }
      pending = data.slice(offset);
    },
    end(): void {
      if (state === "speech") deliver();
    },
    setSilenceMs(ms: number): void {
      silenceFrames = Math.max(pauseFrames + 1, Math.ceil(Math.max(100, ms) / FRAME_MS));
    },
    rejected(pcm: Int16Array): void {
      rejections++;
      if (rejections < 2) return;
      const levels: number[] = [];
      for (let i = 0; i + frame <= pcm.length; i += frame) levels.push(rms(pcm.subarray(i, i + frame)));
      levels.sort((a, b) => a - b);
      learned = Math.max(learned, Math.min(LEARNED_MAX, (levels[Math.floor(levels.length * 0.95)] ?? 0) * 1.3));
    },
    accepted(): void {
      rejections = 0;
      learned = 0;
    },
    reset(): void {
      const was = state === "speech";
      toIdle();
      preRoll = [];
      pending = new Int16Array(0);
      if (was) events.speaking(false);
    },
    get speaking(): boolean {
      return state === "speech";
    },
    get quietMs(): number {
      return state === "speech" ? quiet * FRAME_MS : 0;
    },
    get noiseFloor(): number {
      return floor;
    },
  };
}
