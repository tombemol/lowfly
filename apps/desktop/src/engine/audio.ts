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
  readonly aecActive?: boolean;
}

export class MicError extends Error {}

/** 40 ms PCM16 chunks at the rate the model wants. */
export async function openMic(
  deviceId: string | null,
  rate: number,
  onChunk: (pcm: Int16Array, loudness: number) => void,
  onLost: () => void,
  onAecChange?: (active: boolean | undefined) => void,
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
      return openMic(null, rate, onChunk, onLost, onAecChange);
    }
    if (name === "NotFoundError") throw new MicError("Nenhum microfone encontrado. Conecte um e tente de novo.");
    if (name === "NotAllowedError")
      throw new MicError("O Windows bloqueou o microfone. Libere em Configurações > Privacidade > Microfone.");
    if (name === "NotReadableError") throw new MicError("Outro programa está usando o microfone. Feche-o ou escolha outro.");
    throw new MicError("Não consegui abrir o microfone. Escolha outro nas configurações.");
  }

  let context: AudioContext | null = null;
  let source: MediaStreamAudioSourceNode | null = null;
  let node: AudioWorkletNode | null = null;
  const track = stream.getAudioTracks()[0];
  try {
    context = new AudioContext({ sampleRate: rate, latencyHint: "interactive" });
    const module = URL.createObjectURL(new Blob([CAPTURE_WORKLET], { type: "text/javascript" }));
    try {
      await context.audioWorklet.addModule(module);
    } finally {
      URL.revokeObjectURL(module);
    }
    source = context.createMediaStreamSource(stream);
    node = new AudioWorkletNode(context, "lowfly-capture", {
      numberOfInputs: 1,
      numberOfOutputs: 0,
      processorOptions: { size: Math.round(rate * 0.04) },
    });
    node.port.onmessage = (event: MessageEvent<Int16Array>) => onChunk(event.data, level(event.data));
    source.connect(node);
    await context.resume();
  } catch (error) {
    if (node) {
      node.port.onmessage = null;
      node.disconnect();
    }
    source?.disconnect();
    if (track) track.onended = null;
    for (const item of stream.getTracks()) item.stop();
    if (context) void context.close().catch(() => {});
    throw error;
  }

  let open = true;
  const readAecActive = (): boolean | undefined => {
    if (!open || track?.readyState === "ended") return undefined;
    const value: unknown = typeof track?.getSettings === "function" ? track.getSettings().echoCancellation : undefined;
    if (typeof value === "boolean") return value;
    if (typeof value !== "string") return undefined;
    switch (value.trim().toLowerCase()) {
      case "all":
      case "remote-only":
        return true;
      case "none":
        return false;
      default:
        return undefined;
    }
  };
  let aecActive = readAecActive();
  const refreshAec = () => {
    const next = readAecActive();
    if (next === aecActive) return;
    aecActive = next;
    onAecChange?.(next);
  };
  navigator.mediaDevices.addEventListener("devicechange", refreshAec);
  if (track) track.onended = () => {
    if (!open) return;
    refreshAec();
    onLost();
  };
  return {
    get aecActive() {
      return aecActive;
    },
    close() {
      if (!open) return;
      open = false;
      navigator.mediaDevices.removeEventListener("devicechange", refreshAec);
      refreshAec();
      if (track) track.onended = null;
      if (node) {
        node.port.onmessage = null;
        node.disconnect();
      }
      source?.disconnect();
      for (const item of stream.getTracks()) item.stop();
      if (context) void context.close().catch(() => {});
    },
  };
}

const MAX_STREAM_BUFFER_BYTES = 8 * 1024 * 1024;
const MAX_ITEM_SPANS = 32;
const ITEM_SPAN_TTL_MS = 30_000;

interface SpanSegment {
  start: number;
  duration: number;
}

interface ItemSpan {
  totalMs: number;
  settledMs: number;
  lastUsedAt: number;
  segments: Set<SpanSegment>;
}

interface StreamState {
  id: string;
  mime: string;
  gen: number;
  queue: Uint8Array[];
  allChunks: Uint8Array[];
  totalBytes: number;
  ended: boolean;
  cancelled: boolean;
  started: boolean;
  playingStarted: boolean;
  fallback: boolean;
  useMediaSource: boolean;
  audio: HTMLAudioElement | null;
  mediaSource: MediaSource | null;
  sourceBuffer: SourceBuffer | null;
  mediaNode: MediaElementAudioSourceNode | null;
  objectUrl: string | null;
  finishPlayback: (() => void) | null;
  resolveEnd: (() => void) | null;
}

function concatBytes(chunks: Uint8Array[]): Uint8Array {
  let total = 0;
  for (const chunk of chunks) total += chunk.length;
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.length;
  }
  return out;
}

/** Gapless playback of 24 kHz chunks that can be dropped at once when the user barges in. */
export class Player {
  private readonly context = new AudioContext({ sampleRate: 24000, latencyHint: "interactive" });
  private readonly gain = this.context.createGain();
  private readonly analyser = this.context.createAnalyser();
  private readonly scope = new Float32Array(512);
  private readonly sources = new Set<AudioBufferSourceNode>();
  private readonly itemSpans = new Map<string, ItemSpan>();
  private readonly streams = new Map<string, StreamState>();
  private readonly mediaQueue: StreamState[] = [];
  private activeMediaStream: StreamState | null = null;
  private streamSerial = 0;
  private next = 0;
  private playGen = 0;
  private decoding = 0;
  private turnPlayed = false;
  private firstPlayedTimer: ReturnType<typeof setTimeout> | null = null;
  private firstPlayedTarget = Number.POSITIVE_INFINITY;
  /** Kept until they end: Chromium forgets the end event of an utterance nobody holds. */
  private readonly utterances = new Set<SpeechSynthesisUtterance>();
  onIdle: () => void = () => {};
  onFirstPlayed?: (atMs: number) => void;

  constructor() {
    this.analyser.fftSize = 512;
    this.gain.connect(this.analyser);
    this.analyser.connect(this.context.destination);
  }

  get playing(): boolean {
    return this.sources.size > 0 || this.utterances.size > 0 || this.decoding > 0 || this.streams.size > 0;
  }

  get speakingLocally(): boolean {
    return typeof window !== "undefined" && Boolean(window.speechSynthesis?.speaking);
  }

  private renderTime(): { contextTime: number; performanceTime: number | null } {
    if (typeof this.context.getOutputTimestamp === "function") {
      const ts = this.context.getOutputTimestamp();
      if (ts && typeof ts.contextTime === "number" && Number.isFinite(ts.contextTime) && ts.contextTime > 0) {
        const perf =
          typeof ts.performanceTime === "number" && Number.isFinite(ts.performanceTime) && ts.performanceTime > 0
            ? ts.performanceTime
            : null;
        return { contextTime: ts.contextTime, performanceTime: perf };
      }
    }
    return { contextTime: this.context.currentTime, performanceTime: null };
  }

  private pruneItemSpans(): void {
    const nowMs = Date.now();
    for (const [id, span] of this.itemSpans) {
      if (span.segments.size === 0 && (nowMs - span.lastUsedAt > ITEM_SPAN_TTL_MS || this.itemSpans.size > MAX_ITEM_SPANS)) {
        this.itemSpans.delete(id);
      }
    }
  }

  private cancelFirstPlayedTimer(): void {
    if (this.firstPlayedTimer !== null) {
      clearTimeout(this.firstPlayedTimer);
      this.firstPlayedTimer = null;
    }
    this.firstPlayedTarget = Number.POSITIVE_INFINITY;
  }

  private fireFirstPlayed(atMs: number, gen: number): void {
    if (gen !== this.playGen || this.turnPlayed) return;
    this.cancelFirstPlayedTimer();
    this.turnPlayed = true;
    this.onFirstPlayed?.(atMs);
  }

  private scheduleFirstPlayed(start: number, gen: number): void {
    if (gen !== this.playGen || this.turnPlayed) return;
    if (this.firstPlayedTimer !== null && start >= this.firstPlayedTarget) return;
    this.cancelFirstPlayedTimer();
    this.firstPlayedTarget = start;
    let attempts = 0;
    const poll = () => {
      this.firstPlayedTimer = null;
      if (gen !== this.playGen || this.turnPlayed || !this.playing) return;
      const render = this.renderTime();
      if (render.contextTime >= start) {
        const atMs =
          render.performanceTime !== null
            ? Math.max(0, render.performanceTime + (start - render.contextTime) * 1000)
            : performance.now();
        this.fireFirstPlayed(atMs, gen);
        return;
      }
      attempts += 1;
      if (attempts >= 25) {
        if (this.context.state === "running") this.fireFirstPlayed(performance.now(), gen);
        return;
      }
      const waitMs = Math.max(10, Math.min(80, Math.ceil((start - render.contextTime) * 1000)));
      this.firstPlayedTimer = setTimeout(poll, waitMs);
    };
    const initialMs = Math.max(10, Math.ceil((start - this.context.currentTime) * 1000));
    this.firstPlayedTimer = setTimeout(poll, initialMs);
  }

  private handleIdle(): void {
    if (this.playing) return;
    this.cancelFirstPlayedTimer();
    this.turnPlayed = false;
    this.onIdle();
  }

  playedMs(itemId: string): number | null {
    const span = this.itemSpans.get(itemId);
    if (!span) return null;
    span.lastUsedAt = Date.now();
    const now = this.renderTime().contextTime;
    let played = span.settledMs;
    for (const seg of span.segments) {
      played += Math.max(0, Math.min(seg.duration, now - seg.start)) * 1000;
    }
    return Math.max(0, Math.min(span.totalMs, played));
  }

  private scheduleBuffer(buffer: AudioBuffer, itemId?: string, gen = this.playGen): void {
    void this.context.resume();
    const source = this.context.createBufferSource();
    source.buffer = buffer;
    source.connect(this.gain);
    const start = Math.max(this.context.currentTime + (this.sources.size ? 0 : 0.05), this.next);
    source.start(start);
    this.next = start + buffer.duration;
    let seg: SpanSegment | null = null;
    let span: ItemSpan | null = null;
    if (itemId) {
      span = this.itemSpans.get(itemId) ?? { totalMs: 0, settledMs: 0, lastUsedAt: Date.now(), segments: new Set() };
      seg = { start, duration: buffer.duration };
      span.segments.add(seg);
      span.totalMs += buffer.duration * 1000;
      span.lastUsedAt = Date.now();
      this.itemSpans.set(itemId, span);
      this.pruneItemSpans();
    }
    this.sources.add(source);
    this.scheduleFirstPlayed(start, gen);
    source.onended = () => {
      this.sources.delete(source);
      if (span && seg && span.segments.delete(seg)) {
        span.settledMs = Math.min(span.totalMs, span.settledMs + seg.duration * 1000);
        span.lastUsedAt = Date.now();
        this.pruneItemSpans();
      }
      this.handleIdle();
    };
  }

  enqueue(pcm: Int16Array, itemId?: string): void {
    if (!pcm.length) return;
    const buffer = this.context.createBuffer(1, pcm.length, 24000);
    const channel = buffer.getChannelData(0);
    for (let i = 0; i < pcm.length; i++) channel[i] = pcm[i]! / 32768;
    this.scheduleBuffer(buffer, itemId, this.playGen);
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
      this.handleIdle();
      return;
    }
    this.scheduleBuffer(buffer, undefined, gen);
  }

  private fallbackToDecode(state: StreamState): void {
    state.fallback = true;
    this.teardownMediaElement(state);
    this.advanceMediaQueue(state);
    if (!state.ended) return;
    const chunks = state.allChunks.splice(0);
    this.streams.delete(state.id);
    if (chunks.length && state.gen === this.playGen) {
      void this.enqueueEncoded(concatBytes(chunks))
        .catch((error) => {
          console.warn("TTS stream fallback decode failed:", error);
          this.handleIdle();
        })
        .finally(() => state.resolveEnd?.());
    } else {
      state.resolveEnd?.();
      this.handleIdle();
    }
  }

  beginStream(mime = "audio/mpeg"): string | null {
    const id = `stream-${++this.streamSerial}`;
    const canMediaSource =
      typeof MediaSource !== "undefined" &&
      typeof MediaSource.isTypeSupported === "function" &&
      MediaSource.isTypeSupported(mime) &&
      typeof Audio !== "undefined" &&
      typeof URL !== "undefined" &&
      typeof URL.createObjectURL === "function";
    const state: StreamState = {
      id,
      mime,
      gen: this.playGen,
      queue: [],
      allChunks: [],
      totalBytes: 0,
      ended: false,
      cancelled: false,
      started: false,
      playingStarted: false,
      fallback: false,
      useMediaSource: canMediaSource,
      audio: null,
      mediaSource: null,
      sourceBuffer: null,
      mediaNode: null,
      objectUrl: null,
      finishPlayback: null,
      resolveEnd: null,
    };
    this.streams.set(id, state);
    if (canMediaSource) {
      try {
        const audio = new Audio();
        audio.preload = "auto";
        const mediaSource = new MediaSource();
        const objectUrl = URL.createObjectURL(mediaSource);
        audio.src = objectUrl;
        const mediaNode = this.context.createMediaElementSource(audio);
        mediaNode.connect(this.gain);
        state.audio = audio;
        state.mediaSource = mediaSource;
        state.objectUrl = objectUrl;
        state.mediaNode = mediaNode;

        const finish = (fromError: boolean) => {
          if (state.cancelled) return;
          if (fromError && !state.playingStarted) {
            this.fallbackToDecode(state);
            return;
          }
          state.cancelled = true;
          this.teardownMediaElement(state);
          this.streams.delete(state.id);
          this.advanceMediaQueue(state);
          state.resolveEnd?.();
          this.handleIdle();
        };
        state.finishPlayback = () => finish(false);

        audio.addEventListener("playing", () => {
          if (state.cancelled || state.gen !== this.playGen) return;
          state.playingStarted = true;
          state.allChunks.length = 0;
          this.fireFirstPlayed(performance.now(), state.gen);
        });
        audio.addEventListener("ended", () => finish(false));
        audio.addEventListener("error", () => finish(true));

        mediaSource.addEventListener("sourceopen", () => {
          if (state.cancelled || state.fallback || state.gen !== this.playGen) return;
          try {
            const sb = mediaSource.addSourceBuffer(mime);
            state.sourceBuffer = sb;
            sb.addEventListener("updateend", () => this.flushMediaStream(state));
            this.flushMediaStream(state);
          } catch {
            finish(true);
          }
        });
      } catch {
        this.teardownMediaElement(state);
        state.useMediaSource = false;
        state.fallback = true;
      }
    }
    return id;
  }

  private teardownMediaElement(state: StreamState): void {
    state.sourceBuffer = null;
    if (state.mediaNode) {
      try {
        state.mediaNode.disconnect();
      } catch {
        // Already disconnected.
      }
      state.mediaNode = null;
    }
    if (state.audio) {
      state.audio.pause();
      state.audio.removeAttribute("src");
      try {
        state.audio.load();
      } catch {
        // Ignore teardown load errors.
      }
      state.audio = null;
    }
    if (state.objectUrl) {
      URL.revokeObjectURL(state.objectUrl);
      state.objectUrl = null;
    }
    state.mediaSource = null;
    state.queue.length = 0;
  }

  private startMediaStream(state: StreamState): void {
    if (state.cancelled || state.fallback || !state.audio || state.gen !== this.playGen) return;
    if (this.activeMediaStream && this.activeMediaStream !== state) {
      if (!this.mediaQueue.includes(state)) this.mediaQueue.push(state);
      return;
    }
    this.activeMediaStream = state;
    state.started = true;
    void this.context.resume();
    void state.audio.play().catch(() => {
      if (!state.cancelled && !state.playingStarted && state.gen === this.playGen) {
        this.fallbackToDecode(state);
      }
    });
  }

  private advanceMediaQueue(finished: StreamState): void {
    if (this.activeMediaStream === finished) this.activeMediaStream = null;
    const idx = this.mediaQueue.indexOf(finished);
    if (idx >= 0) this.mediaQueue.splice(idx, 1);
    while (!this.activeMediaStream && this.mediaQueue.length > 0) {
      const next = this.mediaQueue.shift()!;
      if (!next.cancelled && !next.fallback && next.audio && next.gen === this.playGen) {
        this.startMediaStream(next);
        break;
      }
    }
  }

  private flushMediaStream(state: StreamState): void {
    if (state.cancelled || state.fallback || state.gen !== this.playGen) return;
    const sb = state.sourceBuffer;
    const ms = state.mediaSource;
    if (!sb || !ms || sb.updating) return;
    if (state.queue.length > 0) {
      const merged = concatBytes(state.queue.splice(0));
      try {
        sb.appendBuffer(merged.slice().buffer as ArrayBuffer);
        if (!state.started) this.startMediaStream(state);
      } catch {
        this.fallbackToDecode(state);
      }
      return;
    }
    if (state.ended && ms.readyState === "open") {
      try {
        ms.endOfStream();
      } catch {
        state.finishPlayback?.();
      }
    }
  }

  pushStreamChunk(streamId: string, bytes: Uint8Array): void {
    const state = this.streams.get(streamId);
    if (!state || state.cancelled || state.ended || state.gen !== this.playGen || !bytes.length) return;
    if (state.totalBytes + bytes.length > MAX_STREAM_BUFFER_BYTES) return;
    state.totalBytes += bytes.length;
    if (!state.playingStarted || !state.useMediaSource || state.fallback) {
      state.allChunks.push(bytes);
    }
    if (state.useMediaSource && !state.fallback) {
      state.queue.push(bytes);
      this.flushMediaStream(state);
    }
  }

  async endStream(streamId: string): Promise<void> {
    const state = this.streams.get(streamId);
    if (!state || state.cancelled || state.gen !== this.playGen) return;
    state.ended = true;
    if (state.totalBytes === 0) {
      this.teardownMediaElement(state);
      this.streams.delete(streamId);
      this.advanceMediaQueue(state);
      this.handleIdle();
      return;
    }
    if (!state.useMediaSource || state.fallback) {
      const merged = concatBytes(state.allChunks.splice(0));
      this.streams.delete(streamId);
      this.advanceMediaQueue(state);
      if (state.gen === this.playGen && merged.length) await this.enqueueEncoded(merged);
      else this.handleIdle();
      return;
    }
    this.flushMediaStream(state);
  }

  cancelStream(streamId?: string): void {
    const targets = streamId ? (this.streams.has(streamId) ? [this.streams.get(streamId)!] : []) : [...this.streams.values()];
    for (const state of targets) {
      state.cancelled = true;
      state.allChunks.length = 0;
      this.teardownMediaElement(state);
      this.streams.delete(state.id);
      this.advanceMediaQueue(state);
      state.resolveEnd?.();
    }
    this.handleIdle();
  }

  async enqueueStream(stream: AsyncIterable<Uint8Array>, mime = "audio/mpeg"): Promise<void> {
    const streamId = this.beginStream(mime);
    if (!streamId) return;
    const gen = this.playGen;
    try {
      for await (const chunk of stream) {
        if (gen !== this.playGen) {
          this.cancelStream(streamId);
          return;
        }
        this.pushStreamChunk(streamId, chunk);
      }
      await this.endStream(streamId);
    } catch (error) {
      this.cancelStream(streamId);
      throw error;
    }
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
    this.cancelFirstPlayedTimer();
    this.turnPlayed = false;
    // Snapshot the AudioContext cursor before stop() changes the rendered span.
    const renderNow = this.renderTime().contextTime;
    const nowMs = Date.now();
    for (const span of this.itemSpans.values()) {
      for (const seg of span.segments) {
        span.settledMs += Math.max(0, Math.min(seg.duration, renderNow - seg.start)) * 1000;
      }
      span.segments.clear();
      span.settledMs = Math.min(span.totalMs, span.settledMs);
      span.lastUsedAt = nowMs;
    }
    this.pruneItemSpans();
    for (const state of [...this.streams.values()]) {
      state.cancelled = true;
      state.allChunks.length = 0;
      this.teardownMediaElement(state);
      this.streams.delete(state.id);
      state.resolveEnd?.();
    }
    this.mediaQueue.length = 0;
    this.activeMediaStream = null;
    const sources = [...this.sources];
    this.sources.clear();
    this.next = 0;
    if (sources.length) {
      // A 25 ms fade avoids the click of cutting a waveform.
      const now = this.context.currentTime;
      this.gain.gain.cancelScheduledValues(now);
      this.gain.gain.setValueAtTime(this.gain.gain.value, now);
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
    if (!this.sources.size && !this.streams.size) {
      return this.utterances.size ? 0.35 + 0.25 * Math.sin(performance.now() / 90) : 0;
    }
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
