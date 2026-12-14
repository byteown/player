"use strict";

function foldMusic(value) {
  return (value || "").trim().replace(/\s+/gu," ").toLocaleLowerCase("ru");
}

function musicIdentity(track) {
  return JSON.stringify([foldMusic(track.artist),foldMusic(track.title),foldMusic(track.version)]);
}

// A session owns all feedback. Only explicit Player likes enter the library.
class DiscoveryFlow {
  constructor(rows, mode, enabled, random = Math.random) {
    this.mode = mode;
    this.pool = [];
    this.ids = new Set();
    this.recordings = new Set();
    this.artists = new Map();
    this.boost = new Map();
    this.penalty = new Map();
    this.recent = [];
    this.early = [];
    this.step = 0;
    this.seeds = [];
    this.failedServices = new Set();
    const seeds = new Set();
    for (const row of rows) {
      for (const source of row.sources) {
        this.ids.add(sourceKey(source));
        // Never derive listening preferences from Spotify content.
        if (source.service === "spotify") continue;
        this.recordings.add(musicIdentity(source));
        const artist = foldMusic(source.artist);
        if (!artist || row.hidden || !enabled.has(source.service)) continue;
        this.artists.set(artist, (this.artists.get(artist) || 0) + 1);
        const key = source.service + "/" + artist;
        if (!seeds.has(key)) {
          seeds.add(key);
          this.seeds.push({service:source.service, query:source.artist, artist, tie:random()});
        }
      }
    }
    const weight = seed => this.mode === "familiar" ? this.artists.get(seed.artist) : 0;
    this.seeds.sort((a,b)=>weight(b)-weight(a) || a.tie-b.tie);
    // Keep room for both connected catalogs, even on a large library.
    const lists = ["yandex_music","youtube"].map(s=>this.seeds.filter(seed=>seed.service===s));
    this.seeds = [];
    for (let i=0;i<12 && this.seeds.length<12;i++) {
      for (const list of lists) if (list[i] && this.seeds.length<12) this.seeds.push(list[i]);
    }
  }

  seed() {
    while (this.seeds.length) {
      const item = this.seeds.shift();
      if (!this.failedServices.has(item.service)) return item;
    }
    return null;
  }

  offer(seed, candidates) {
    for (const track of candidates) {
      if (track.service !== seed.service || !track.track_id || !foldMusic(track.artist)
          || !foldMusic(track.title) || track.eligible !== true) continue;
      const key = sourceKey(track);
      const identity = musicIdentity(track);
      if (this.ids.has(key) || this.recordings.has(identity)) continue;
      this.ids.add(key);
      this.recordings.add(identity);
      this.pool.push({track, artist:foldMusic(track.artist), seed:seed.artist});
    }
  }

  score(item) {
    const known = this.artists.get(item.artist) || 0;
    let score = this.mode === "familiar" ? (known ? 6 + Math.min(known,4) : 0) : (known ? 0 : 7);
    score += this.boost.get(item.artist) || 0;
    for (const key of new Set([item.artist,item.seed])) {
      const until = this.penalty.get(key) || 0;
      if (until > this.step) score -= 4 * (until-this.step);
    }
    if (this.recent.includes(item.artist)) score -= 5;
    return score;
  }

  take() {
    if (!this.pool.length) return null;
    const different = this.pool.some(item => item.artist !== this.recent.at(-1));
    let best = -Infinity, index = -1;
    this.pool.forEach((item,i)=>{
      if (different && item.artist === this.recent.at(-1)) return;
      const score = this.score(item);
      if (score > best) { best = score; index = i; }
    });
    this.step++;
    return this.pool.splice(index,1)[0];
  }

  started(item) {
    this.recent.push(item.artist);
    if (this.recent.length>3) this.recent.shift();
  }

  feedback(item, action, played, duration) {
    if (action === "like") this.boost.set(item.artist, 8);
    if (action === "less") {
      this.penalty.set(item.artist,this.step+6);
      this.penalty.set(item.seed,this.step+3);
    }
    const early = action === "skip" && Number.isFinite(played) && played > 0
      && played < Math.min(25, duration > 0 ? duration * 0.3 : 25);
    if (!early) this.early = [];
    else {
      this.early.push(item.artist);
      if (this.early.length >= 3) {
        for (const artist of this.early) this.penalty.set(artist,this.step+3);
        this.early = [];
      }
    }
  }
}
