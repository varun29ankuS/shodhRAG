/**
 * Hands the microphone's sound to the page (`features/listen/microphone.ts`), mixed to one
 * channel, in short blocks. A file of its own: the release's content policy takes no other.
 * Any message asks for the rest; null follows it, and then nothing.
 */
const BLOCK_S = 0.04;

class ListeningTap extends AudioWorkletProcessor {
  constructor() {
    super();
    this.block = new Float32Array(Math.round(sampleRate * BLOCK_S));
    this.length = 0;
    this.over = false;
    this.port.onmessage = () => {
      if (this.over) return;
      this.over = true;
      this.hand();
      this.port.postMessage(null);
    };
  }

  hand() {
    if (this.length === 0) return;
    const block = this.block.slice(0, this.length);
    this.length = 0;
    this.port.postMessage(block, [block.buffer]);
  }

  process([channels]) {
    if (this.over) return false;
    const frames = channels.length > 0 ? channels[0].length : 0;
    for (let i = 0; i < frames; i++) {
      let sum = 0;
      for (const channel of channels) sum += channel[i];
      this.block[this.length++] = sum / channels.length;
      if (this.length === this.block.length) this.hand();
    }
    return true;
  }
}

registerProcessor('listening-tap', ListeningTap);
