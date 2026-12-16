"use strict";

const youtube = (() => {
  let origin = "https://com.byteown.player";
  const allowedOrigin = value => value === "https://com.byteown.player" || /^http:\/\/127\.0\.0\.1:\d+$/.test(value);
  const holder = $("youtube-frame");
  let session;

  function setOrigin(next) {
    if (typeof next !== "string" || !allowedOrigin(next)) return false;
    if (origin !== next) {
      close();
      origin = next;
    }
    return true;
  }

  function send(type, args = {}) {
    session?.frame.contentWindow?.postMessage({type, ...args}, origin);
  }

  function close() {
    if (!session) return;
    clearTimeout(session.deadline);
    session.frame.remove();
    session = null;
    holder.classList?.remove("audio-only");
    holder.hidden = true;
  }

  function fail(code) {
    const reason = ({
      2: "Некорректный идентификатор видео YouTube.",
      5: "Не удалось воспроизвести это видео во встроенном плеере.",
      100: "Видео удалено или доступ к нему ограничен.",
      101: "Автор запретил встраивание этого видео.",
      150: "Автор запретил встраивание этого видео.",
      153: "YouTube не подтвердил идентификатор приложения.",
      [-1]: "Не удалось загрузить плеер YouTube. Проверь подключение."
    })[code] || "Ошибка встроенного плеера YouTube.";
    close();
    renderPlayback({state:"error"}, reason);
  }

  function open(track, volume, position = 0) {
    close();
    if (!/^[\w-]{11}$/.test(track.track_id)) return fail(2);
    const frame = document.createElement("iframe");
    frame.title = "YouTube — " + track.title;
    frame.setAttribute("sandbox", "allow-scripts allow-same-origin allow-presentation");
    frame.allow = "autoplay; encrypted-media; fullscreen";
    const parentOrigin = window.location?.origin;
    const query = (parentOrigin === "tauri://localhost" || parentOrigin === "https://tauri.localhost")
      ? "?parent=" + encodeURIComponent(parentOrigin) : "";
    frame.src = origin + "/index.html" + query;
    const snapshot = {source: "youtube", title: track.title, volume,
      state: "loading", paused: true, seekable: false, finished: false};
    session = {frame, id: track.track_id, position, snapshot, deadline: setTimeout(() => fail(-1), 25000)};
    holder.classList?.add("audio-only");
    holder.hidden = false;
    holder.replaceChildren(frame);
    renderPlayback(snapshot);
  }

  window.addEventListener("message", ({source, origin: from, data}) => {
    if (!session || from !== origin || source !== session.frame.contentWindow || !data) return;
    const {snapshot, id} = session;
    if (data.type === "ready") {
      send("load", {id, volume: snapshot.volume, position: session.position});
    } else if (data.type === "error" && Number.isInteger(data.code)) {
      fail(data.code);
    } else if (data.type === "blocked") {
      clearTimeout(session.deadline);
      holder.classList?.remove("audio-only");
      snapshot.message = "Нажми кнопку воспроизведения в плеере YouTube.";
      renderPlayback(snapshot);
    } else if (data.type === "state" && [-1, 0, 1, 2, 3, 5].includes(data.state)) {
      clearTimeout(session.deadline);
      const valid = n => Number.isFinite(n) && n >= 0;
      snapshot.state = ({0:"finished", 1:"playing", 2:"paused", 3:"buffering"})[data.state] || "loading";
      snapshot.finished = data.state === 0;
      snapshot.paused = data.state !== 1;
      if (data.state === 1) {
        snapshot.message = "";
        holder.classList?.add("audio-only");
        if (document.hidden || (!holder.classList?.contains("audio-only") && document.querySelector("dialog[open]"))) send("pause");
      }
      if (valid(data.position)) snapshot.position = data.position;
      if (valid(data.duration)) snapshot.duration = data.duration;
      snapshot.seekable = snapshot.duration > 0;
      if (valid(data.volume) && data.volume <= 1) snapshot.volume = data.volume;
      renderPlayback(snapshot);
    }
  });

  document.addEventListener("visibilitychange", () => {
    if (document.hidden) send("pause");
  });
  const dialogs = new MutationObserver(() => {
    if (!holder.classList?.contains("audio-only") && document.querySelector("dialog[open]")) send("pause");
  });
  document.querySelectorAll("dialog").forEach(d => dialogs.observe(d, {attributeFilter:["open"]}));
  return {open, close, send, setOrigin, get active() { return Boolean(session); }};
})();
