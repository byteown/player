"use strict";

// Each occurrence is unique even if the same recording appears twice.
// The cursor follows a queue entry through reordering and shuffling.
class PlaybackQueue {
  constructor(random = Math.random) {
    this.random = random;
    this.clear();
  }

  clear() {
    this.items = [];
    this.order = [];
    this.current = null;
    this.repeat = "off";
    this.shuffle = false;
    this.sequence = 0;
  }

  get index() { return this.order.indexOf(this.current); }
  get active() { return this.current !== null; }

  add(sources, next = false) {
    if (!sources.length) throw new RangeError("Empty recording");
    const entry = {key: ++this.sequence, sources};
    for (const list of [this.items, this.order]) {
      const index = next ? list.indexOf(this.current) + 1 : list.length;
      list.splice(index, 0, entry);
    }
    return entry;
  }

  select(entry) {
    if (!entry || !this.order.includes(entry)) return false;
    this.current = entry;
    return true;
  }

  neighbor(step, natural = false) {
    if (!this.order.length) return null;
    if (!this.active) return step > 0 ? this.order[0] : null;
    if (natural && this.repeat === "one") return this.current;
    const index = this.index + step;
    if (this.repeat === "all") return this.order[(index + this.order.length) % this.order.length];
    return this.order[index] ?? null;
  }

  move(entry, step) {
    const index = this.order.indexOf(entry);
    const target = index + step;
    if (index < 0 || target < 0 || target >= this.order.length) return false;
    this.order.splice(index, 1);
    this.order.splice(target, 0, entry);
    if (!this.shuffle) this.items = [...this.order];
    return true;
  }

  remove(entry) {
    const index = this.order.indexOf(entry);
    if (index < 0) return false;
    this.order.splice(index, 1);
    this.items.splice(this.items.indexOf(entry), 1);
    if (entry === this.current) this.current = null;
    return true;
  }

  setShuffle(enabled) {
    if (enabled === this.shuffle) return;
    this.shuffle = enabled;
    if (!enabled) {
      this.order = [...this.items];
      return;
    }
    const start = this.index + 1;
    for (let i = this.order.length - 1; i > start; i--) {
      const j = start + Math.floor(this.random() * (i - start + 1));
      [this.order[i], this.order[j]] = [this.order[j], this.order[i]];
    }
  }

  snapshot(position, volume) {
    const indices = new Map(this.items.map((entry,i) => [entry, i]));
    return {
      items:this.items.map(entry => entry.sources.map(({service,track_id,title}) => ({service,track_id,title}))),
      order:this.order.map(entry => indices.get(entry)),
      current:indices.get(this.current) ?? null,
      shuffle:this.shuffle, repeat:this.repeat, position, volume
    };
  }

  restore(data) {
    this.clear();
    for (const sources of data.items) this.add(sources);
    this.order = data.order.map(i => this.items[i]);
    this.current = this.items[data.current] ?? null;
    this.shuffle = data.shuffle;
    this.repeat = data.repeat;
  }

  cycleRepeat() {
    this.repeat = {off:"all", all:"one", one:"off"}[this.repeat];
  }
}
