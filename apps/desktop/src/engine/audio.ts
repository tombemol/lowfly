// Microphone in, voice out. The page does both so the browser's echo canceller hears what we play:
// the user can talk over LowFly without headphones.
import { level } from "./pcm.ts";

const CAPTURE_WORKLET = `
class Capture extends AudioWorkletProcessor {
  constructor(options) {
    super();
    this.size = options.processorOptions.size;
    this.buffer = new Int16Array(this.size);
    this.at = 0;
  }
  process(inputs) {
    const input = inputs[0] && inputs[0][0];
    if (!input) return true;
    for (let i = 0; i < input.length; i++) {
      const v = Math.max(-1, Math.min(1, input[i]));
      this.buffer[this.at++] = v < 0 ? v * 32768 : v * 32767;
      if (this.at === this.size) {
        const full = this.buffer;
        this.port.postMessage(full, [full.buffer]);
        this.buffer = new Int16Array(this.size);
        this.at = 0;
      }
    }
    return true;
  }
}
registerProcessor("lowfly-capture", Capture);
`;

export interface Mic {
  close(): void;
}

export class MicError extends Error {}

/** 40 ms PCM16 chunks at the rate the model wants. */
export async function openMic(
  deviceId: string | null,
  rate: number,
  onChunk: (pcm: Int16Array, loudness: number) => void,
  onLost: () => void,
): Promise<Mic> {
  const wanted = (id: string | null): MediaStreamConstraints => ({
    audio: {
      ...(id ? { deviceId: { exact: id } } : {}),
      channelCount: 1,
      echoCancellation: true,
      noiseSuppression: true,
      autoGainControl: true,
    },
  });
  let stream: MediaStream;
  try {
    stream = await navigator.mediaDevices.getUserMedia(wanted(deviceId));
  } catch (error) {
    const name = error instanceof DOMException ? error.name : "";
    // The chosen microphone was unplugged: fall back to the Windows default.
    if (deviceId && (name === "OverconstrainedError" || name === "NotFoundError")) {
      return openMic(null, rate, onChunk, onLost);
    }
    if (name === "NotFoundError") throw new MicError("Nenhum microfone encontrado. Conecte um e tente de novo.");
    if (name === "NotAllowedError")
      throw new MicError("O Windows bloqueou o microfone. Libere em Configurações > Privacidade > Microfone.");
    if (name === "NotReadableError") throw new MicError("Outro programa está usando o microfone. Feche-o ou escolha outro.");
    throw new MicError("Não consegui abrir o microfone. Escolha outro nas configurações.");
  }

  const context = new AudioContext({ sampleRate: rate, latencyHint: "interactive" });
  const module = URL.createObjectURL(new Blob([CAPTURE_WORKLET], { type: "text/javascript" }));
  try {
    await context.audioWorklet.addModule(module);
  } finally {
    URL.revokeObjectURL(module);
  }
  const source = context.createMediaStreamSource(stream);
  const node = new AudioWorkletNode(context, "lowfly-capture", {
    numberOfInputs: 1,
    numberOfOutputs: 0,
    processorOptions: { size: Math.round(rate * 0.04) },
  });
  node.port.onmessage = (event: MessageEvent<Int16Array>) => onChunk(event.data, level(event.data));
  source.connect(node);
  await context.resume();
  let open = true;
  const track = stream.getAudioTracks()[0];
  if (track) track.onended = () => open && onLost();
  return {
    close() {
      open = false;
      node.port.onmessage = null;
      source.disconnect();
      for (const item of stream.getTracks()) item.stop();
      void context.close();
    },
  };
}

/** Gapless playback of 24 kHz chunks that can be dropped at once when the user barges in. */
export class Player {
  private readonly context = new AudioContext({ sampleRate: 24000, latencyHint: "interactive" });
  private readonly gain = this.context.createGain();
  private readonly analyser = this.context.createAnalyser();
  private readonly scope = new Float32Array(512);
  private readonly sources = new Set<AudioBufferSourceNode>();
  private currentItemId: string | null = null;
  private itemSpans = new Map<string, { start: number; duration: number; playedBefore: number }>();
  private next = 0;
  private playGen = 0;
  private decoding = 0;
  /** Kept until they end: Chromium forgets the end event of an utterance nobody holds. */
  private readonly utterances = new Set<SpeechSynthesisUtterance>();
  onIdle: () => void = () => {};

  constructor() {
    this.analyser.fftSize = 512;
    this.gain.connect(this.analyser);
    this.analyser.connect(this.context.destination);
  }

  get playing(): boolean {
    return this.sources.size > 0 || this.utterances.size > 0 || this.decoding > 0;
  }

  get speakingLocally(): boolean {
    return false;
  }

  playedMs(itemId: string): number | null {
    const span = this.itemSpans.get(itemId);
    if (!span) return null;
    const elapsed = Math.max(0, this.context.currentTime - span.start) * 1000;
    return Math.max(0, Math.min(span.duration * 1000, span.playedBefore + elapsed));
  }

  enqueue(pcm: Int16Array, itemId?: string): void {
    if (!pcm.length) return;
    void this.context.resume();
    const buffer = this.context.createBuffer(1, pcm.length, 24000);
    const channel = buffer.getChannelData(0);
    for (let i = 0; i < pcm.length; i++) channel[i] = pcm[i]! / 32768;
    const source = this.context.createBufferSource();
    source.buffer = buffer;
    source.connect(this.gain);
    const start = Math.max(this.context.currentTime + (this.sources.size ? 0 : 0.05), this.next);
    source.start(start);
    this.next = start + buffer.duration;
    if (itemId) {
      const old = itemId === this.currentItemId ? this.itemSpans.get(itemId) : undefined;
      this.itemSpans.set(itemId, old
        ? { ...old, duration: old.duration + buffer.duration }
        : { start, duration: buffer.duration, playedBefore: 0 });
      this.currentItemId = itemId;
    }
    this.sources.add(source);
    source.onended = () => {
      this.sources.delete(source);
      if (!this.playing) this.onIdle();
    };
  }

  async enqueueEncoded(bytes: Uint8Array): Promise<void> {
    if (!bytes.length) return;
    const gen = this.playGen;
    this.decoding += 1;
    let buffer: AudioBuffer;
    try {
      const copy = bytes.slice().buffer as ArrayBuffer;
      buffer = await this.context.decodeAudioData(copy);
    } finally {
      this.decoding = Math.max(0, this.decoding - 1);
    }
    if (gen !== this.playGen) {
      if (!this.playing) this.onIdle();
      return;
    }
    void this.context.resume();
    const source = this.context.createBufferSource();
    source.buffer = buffer;
    source.connect(this.gain);
    const start = Math.max(this.context.currentTime + (this.sources.size ? 0 : 0.05), this.next);
    source.start(start);
    this.next = start + buffer.duration;
    this.sources.add(source);
    source.onended = () => {
      this.sources.delete(source);
      if (!this.playing) this.onIdle();
    };
  }

  speak(text: string, language: string, localOnly = false, onError?: (reason: string) => void): boolean {
    const all = speechSynthesis.getVoices().filter((voice) => voice.lang.replace("_", "-").startsWith(language.slice(0, 2)));
    const voices = localOnly ? all.filter((voice) => voice.localService === true) : all;
    if (localOnly && voices.length === 0) return false;
    const utterance = new SpeechSynthesisUtterance(text);
    utterance.lang = language;
    utterance.voice = localOnly
      ? voices.find((voice) => voice.lang.replace("_", "-") === language) ?? voices[0] ?? null
      : voices.find((voice) => /natural|online/i.test(voice.name) && voice.lang === language) ??
        voices.find((voice) => voice.lang === language) ??
        voices[0] ??
        null;
    utterance.rate = 1.15;
    this.utterances.add(utterance);
    const finish = () => {
      clearTimeout(guard);
      if (this.utterances.delete(utterance) && !this.playing) this.onIdle();
    };
    // The microphone is deaf while a voice plays, so a lost end event must not last.
    const guard = setTimeout(finish, 6000 + 130 * [...this.utterances].reduce((sum, u) => sum + u.text.length, 0));
    utterance.onend = finish;
    utterance.onerror = (event) => {
      onError?.(event.error || "speech synthesis failed");
      finish();
    };
    speechSynthesis.speak(utterance);
    return true;
  }

  clear(): void {
    this.playGen += 1;
    // Snapshot the AudioContext cursor before stop() changes the rendered span.
    for (const [id, span] of this.itemSpans) {
      const played = this.playedMs(id);
      if (played !== null) this.itemSpans.set(id, { start: Number.POSITIVE_INFINITY, duration: span.duration, playedBefore: played });
    }
    this.currentItemId = null;
    const sources = [...this.sources];
    this.sources.clear();
    this.next = 0;
    if (sources.length) {
      // A 25 ms fade avoids the click of cutting a waveform.
      const now = this.context.currentTime;
      this.gain.gain.setValueAtTime(1, now);
      this.gain.gain.linearRampToValueAtTime(0, now + 0.025);
      this.gain.gain.setValueAtTime(1, now + 0.04);
      for (const source of sources) {
        source.onended = null;
        try {
          source.stop(now + 0.03);
        } catch {
          // Already finished.
        }
      }
    }
    if (this.utterances.size) {
      this.utterances.clear();
      speechSynthesis.cancel();
    }
  }

  level(): number {
    if (!this.sources.size) return this.utterances.size ? 0.35 + 0.25 * Math.sin(performance.now() / 90) : 0;
    this.analyser.getFloatTimeDomainData(this.scope);
    let sum = 0;
    for (const sample of this.scope) sum += sample * sample;
    const rms = Math.sqrt(sum / this.scope.length);
    return rms < 1e-4 ? 0 : Math.min(1, Math.max(0, (20 * Math.log10(rms) + 50) / 42));
  }

  /** Two soft notes: rising when LowFly starts listening, falling when it stops. */
  chime(kind: "on" | "off"): void {
    void this.context.resume();
    const notes = kind === "on" ? [587, 880] : [659, 440];
    notes.forEach((frequency, index) => {
      const at = this.context.currentTime + 0.02 + index * 0.075;
      const oscillator = this.context.createOscillator();
      const volume = this.context.createGain();
      oscillator.type = "sine";
      oscillator.frequency.value = frequency;
      volume.gain.setValueAtTime(0, at);
      volume.gain.linearRampToValueAtTime(0.07, at + 0.012);
      volume.gain.exponentialRampToValueAtTime(0.0005, at + 0.16);
      oscillator.connect(volume).connect(this.context.destination);
      oscillator.start(at);
      oscillator.stop(at + 0.18);
    });
  }
}
