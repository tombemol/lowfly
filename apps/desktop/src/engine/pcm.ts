// PCM16 helpers that work in the page and in Node.

export function pcmToBase64(pcm: Int16Array): string {
  const bytes = new Uint8Array(pcm.buffer, pcm.byteOffset, pcm.byteLength);
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(binary);
}

export function base64ToPcm(data: string): Int16Array {
  const binary = atob(data);
  const bytes = new Uint8Array(binary.length & ~1);
  for (let i = 0; i < bytes.length; i++) bytes[i] = binary.charCodeAt(i);
  return new Int16Array(bytes.buffer);
}

/** Loudness 0..1, roughly perceptual, for meters and simple voice detection. */
export function level(pcm: Int16Array): number {
  if (!pcm.length) return 0;
  let sum = 0;
  for (const sample of pcm) sum += sample * sample;
  const rms = Math.sqrt(sum / pcm.length) / 32768;
  if (rms < 1e-5) return 0;
  return Math.min(1, Math.max(0, (20 * Math.log10(rms) + 60) / 50));
}

const decibels = (pcm: Int16Array): number => {
  let sum = 0;
  for (const sample of pcm) sum += sample * sample;
  return 10 * Math.log10(sum / Math.max(1, pcm.length) / 32768 ** 2 + 1e-10);
};

/**
 * Keeps other people in the room out of the way. Once the server confirmed speech we know how loud the user is;
 * sound clearly below that becomes silence, so it cannot delay the answer or cancel a running action.
 * Until then, and again after a while of not hearing the user, everything passes.
 */
export class VoiceGate {
  /** Sound this far under the user's voice is somebody else. */
  static readonly MARGIN = 10;
  private readonly rate: number;
  private reference: number | null = null;
  private smooth = -100;
  private recent: number[] = [];
  private held: Int16Array[] = [];
  private openMs = 0;
  private calmMs = 0;

  constructor(rate = 16000) {
    this.rate = rate;
  }

  /** The server understood speech just now: learn its loudness from the last seconds that passed. */
  heard() {
    if (this.recent.length < 5) return;
    const sorted = [...this.recent].sort((a, b) => a - b);
    const loud = sorted[Math.floor(sorted.length * 0.85)]!;
    this.reference = this.reference === null ? loud : Math.max(loud, this.reference - 3);
    this.calmMs = 0;
    this.recent = [];
  }

  /** The chunks to send for this one: itself, silence, or itself after the start of the word that opened the gate. */
  pass(pcm: Int16Array): Int16Array[] {
    const ms = (pcm.length / this.rate) * 1000;
    const now = decibels(pcm);
    const weight = Math.min(1, ms / 120);
    this.smooth += (now - this.smooth) * (now > this.smooth ? Math.min(1, weight * 2) : weight);
    const reference = this.reference;
    if (reference === null || this.smooth > reference - VoiceGate.MARGIN) this.openMs = 440;
    else this.openMs -= ms;
    this.calmMs += ms;
    // Someone who speaks lower than before must be heard again soon.
    if (reference !== null && this.calmMs > 6000) this.reference = reference - (0.5 * ms) / 1000;
    if (this.openMs > 0) {
      this.recent.push(this.smooth);
      if (this.recent.length * ms > 4000) this.recent.shift();
      return [...this.held.splice(0), pcm];
    }
    this.held.push(pcm);
    if (this.held.length * ms > 240) this.held.shift();
    return [new Int16Array(pcm.length)];
  }
}
