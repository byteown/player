"use strict";

// This document is served under a separate origin. Never accept arbitrary
// method names, data URLs, credentials or application commands from it.
(() => {
  const allowedParents = new Set([
    "http://tauri.localhost",
    "https://tauri.localhost",
    "tauri://localhost"
  ]);
  function resolveParentOrigin() {
    const param = new URLSearchParams(location.search || "").get("parent");
    if (param && allowedParents.has(param)) return param;
    if (document.referrer) {
      try {
        const ref = new URL(document.referrer).origin;
        if (allowedParents.has(ref)) return ref;
      } catch {}
    }
    return "http://tauri.localhost";
  }
  const parentOrigin = resolveParentOrigin();
  const validHost = location.origin === "https://com.byteown.player" ||
    /^http:\/\/127\.0\.0\.1:\d+$/.test(location.origin);
  if (parent === window || !validHost) return;
  let player;
  let active = false;
  let initialized = false;
  let desiredVolume = null;
  const send = (type, payload = {}) => parent.postMessage({type, ...payload}, parentOrigin);

  function applyVolume(value) {
    if (!Number.isFinite(value)) return;
    const clamped = Math.max(0, Math.min(1, value));
    desiredVolume = clamped;
    if (!active || !player) return;
    const pct = Math.round(clamped * 100);
    if (pct <= 0) {
      player.mute?.();
      player.setVolume?.(0);
    } else {
      player.unMute?.();
      player.setVolume?.(pct);
    }
  }

  function report() {
    if (!active) return;
    const volume = desiredVolume !== null
      ? desiredVolume
      : (player.isMuted() ? 0 : player.getVolume() / 100);
    send("state", {
      state: player.getPlayerState(),
      position: player.getCurrentTime(),
      duration: player.getDuration(),
      volume
    });
  }

  window.onYouTubeIframeAPIReady = () => send("ready");
  window.addEventListener("message", ({source, origin, data}) => {
    if (source !== parent || origin !== parentOrigin || !data) return;
    if (data.type === "load" && !initialized && typeof data.id === "string" &&
        /^[a-zA-Z0-9_-]{11}$/.test(data.id) && window.YT?.Player) {
      initialized = true;
      desiredVolume = Number.isFinite(data.volume) ? Math.max(0, Math.min(1, data.volume)) : null;
      player = new YT.Player("player", {
        width: "100%", height: "100%", videoId: data.id,
        playerVars: {origin: location.origin, controls: 1, playsinline: 1, autoplay: 0,
          start: Number.isFinite(data.position) ? Math.max(0, Math.floor(data.position)) : 0},
        events: {
          onReady() {
            active = true;
            if (desiredVolume !== null) applyVolume(desiredVolume);
            report();
            if (!document.hidden) player.playVideo();
          },
          onStateChange() {
            const st = player.getPlayerState();
            if (st === 1) {
              if (document.hidden) player.pauseVideo();
              else if (desiredVolume !== null) applyVolume(desiredVolume);
            }
            report();
          },
          onAutoplayBlocked() { send("blocked"); },
          onError(e) { active = false; send("error", {code: e.data}); }
        }
      });
      return;
    }
    if (!active) return;
    switch (data.type) {
      case "status": report(); break;
      case "pause": player.pauseVideo(); break;
      case "toggle_pause":
        if (player.getPlayerState() === 1) player.pauseVideo();
        else if (!document.hidden) player.playVideo();
        break;
      case "seek":
        if (Number.isFinite(data.seconds) && data.seconds >= 0) player.seekTo(data.seconds, true);
        break;
      case "volume":
        if (Number.isFinite(data.value) && data.value >= 0 && data.value <= 1) {
          applyVolume(data.value);
          report();
        }
        break;
    }
  });
  document.addEventListener("visibilitychange", () => {
    if (active && document.hidden) player.pauseVideo();
  });
  const api = document.createElement("script");
  api.src = "https://www.youtube.com/iframe_api";
  api.onerror = () => send("error", {code: -1});
  document.head.append(api);
})();
