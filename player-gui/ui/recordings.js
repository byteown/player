"use strict";

function sourceKey(source) {
  return source.service + "/" + source.track_id;
}

let cachedView;
let cachedHidden;
let cachedRows;
function currentRows(view) {
  if (cachedView !== view || cachedHidden !== view.hidden) {
    cachedRows = libraryRows(view);
    cachedView = view;
    cachedHidden = view.hidden;
  }
  return cachedRows;
}
function clearRows() {
  orderedView = cachedRows = cachedHidden = cachedView = null;
  coverObserver?.disconnect();
  $("tracks").replaceChildren();
}
function searchable(sources, hidden) {
  const search = sources.flatMap(t => [t.title, t.artist, t.album, t.version]).join("\n").toLocaleLowerCase("ru");
  return {sources, hidden, search, track:sources.length === 1 ? sources[0] : null};
}
function libraryRows(view) {
  if (!view.recordings?.length) {
    return view.tracks.filter(t => Object.hasOwn(providers,t.service)).map(track => searchable([{...track, own:true}], false));
  }
  const hidden = new Set(view.hidden.map(sourceKey));
  return view.recordings.map(({sources}) => {
    sources = sources.filter(({track}) => Object.hasOwn(providers,track.source.service));
    if (!sources.length) return null;
    const tracks = sources.map(({track:{source, metadata}, own, imported}) => ({
      service:source.service, track_id:source.track_id,
      title:metadata.title, artist:metadata.artists.join(", "),
      album:metadata.album, version:metadata.version, duration:metadata.duration_ms,
      cover:metadata.cover_url, own, imported
    }));
    if (tracks.length > 1) {
      for (const track of tracks) {
        track.alternateCover = tracks.find(other => other.cover && other.cover !== track.cover)?.cover;
      }
    }
    return searchable(tracks, tracks.some(track => track.imported && hidden.has(sourceKey(track))));
  }).filter(Boolean);
}

function selectedSource(row, filter) {
  if (filter === "own") return row.sources.find(track => track.own);
  return row.sources.find(track => track.service === filter)
    ?? row.sources.find(track => embeddedProviders.has(track.service))
    ?? row.sources[0];
}

// Keep the last sorted view only. Search never changes the ordering.
let orderedView;
function visibleRows(rows, filter, query, sort) {
  const available = embeddedProviders.size;
  if (orderedView?.rows !== rows || orderedView.filter !== filter ||
      orderedView.sort !== sort || orderedView.available !== available) {
    orderedView = {rows, filter, sort, available, result:orderRows(rows,filter,sort)};
  }
  return query ? orderedView.result.filter(row=>row.search.includes(query)) : orderedView.result;
}

function orderRows(rows, filter, sort) {
  const result = [];
  for (const row of rows) {
    if (row.hidden !== (filter === "hidden")) continue;
    if (filter === "own" && !row.sources.some(t => t.own)) continue;
    if (providers[filter] && !row.sources.some(t => t.service === filter)) continue;
    result.push(row.track ? row : {...row, track:selectedSource(row, filter)});
  }
  if (sort === "newest") result.reverse();
  if (["title","artist","album","duration"].includes(sort)) {
    result.sort(({track:a},{track:b}) => {
      const first = a[sort], second = b[sort];
      if (!first !== !second) return first ? -1 : 1;
      const order = sort === "duration" ? (first ?? 0) - (second ?? 0)
        : trackCompare.compare(first ?? "", second ?? "");
      return order || trackCompare.compare(a.title, b.title);
    });
  }
  return result;
}

async function toggleHidden(row) {
  if (busy || guestMode || !library) return;
  busy = true;
  const sources = row.sources.filter(source => source.imported)
    .map(({service, track_id}) => ({kind:"remote",service,track_id}));
  try {
    library.hidden = await invoke("set_hidden", {sources, hidden:!row.hidden});
    render();
    message("library-message", row.hidden ? "Запись возвращена в «Коллекцию»."
      : "Запись скрыта на этом устройстве. Вернуть её можно в разделе «Скрытые».");
  } catch (error) {
    actionError(error,"library-message");
  } finally {
    busy = false;
  }
}

// Chromium may fetch every new src on an already loaded lazy image.
// Delay assigning the URL until the row is near the scroll viewport.
let coverObserver;
function bindCover(image, track, lazy = true) {
  const url = track?.cover || track?.alternateCover || "artwork.svg";
  const alternate = track?.alternateCover || "artwork.svg";
  if (image.dataset.cover === url && image.dataset.alternate === alternate) return;
  coverObserver?.unobserve(image);
  image.dataset.cover = url;
  image.dataset.alternate = alternate;
  const triedProxy = new Set();
  const advanceCover = (failed) => {
    if (image.dataset.cover !== url || image.dataset.alternate !== alternate) return;
    if (failed === url && alternate !== url && alternate !== "artwork.svg") {
      image.src = alternate;
      return;
    }
    delete image.dataset.cover;
    image.src = "artwork.svg";
  };
  image.onerror = () => {
    const current = image.getAttribute("src");
    if (!current || current === "artwork.svg") return;
    if (typeof invoke === "function" && current.startsWith("https://") && !triedProxy.has(current)) {
      triedProxy.add(current);
      invoke("remote_cover", { url: current })
        .then((dataUrl) => {
          if (image.dataset.cover !== url || image.dataset.alternate !== alternate) return;
          if (dataUrl) image.src = dataUrl;
          else advanceCover(current);
        })
        .catch(() => advanceCover(current));
      return;
    }
    advanceCover(current);
  };
  if (!lazy || url === "artwork.svg" || typeof IntersectionObserver === "undefined") {
    image.src = url;
    return;
  }
  coverObserver ??= new IntersectionObserver(entries=>{
    for (const {target,isIntersecting} of entries) {
      if (!isIntersecting || !target.isConnected) continue;
      coverObserver.unobserve(target);
      target.src = target.dataset.cover;
    }
  }, {root:null,rootMargin:"320px 0px"});
  if (image.getAttribute("src") !== "artwork.svg") image.src = "artwork.svg";
  coverObserver.observe(image);
}

const yandexPrefetchedAt = new Map();
function maybePrefetchYandex(track) {
  if (!track || track.service !== "yandex_music" || guestMode || !embeddedProviders.has("yandex_music")
      || typeof invoke !== "function") return;
  const now = Date.now();
  const prev = yandexPrefetchedAt.get(track.track_id) ?? 0;
  if (now - prev < 30_000) return;
  yandexPrefetchedAt.set(track.track_id, now);
  if (yandexPrefetchedAt.size > 64) yandexPrefetchedAt.delete(yandexPrefetchedAt.keys().next().value);
  void invoke("prefetch_yandex", { trackId: track.track_id }).catch(() => {});
}

function trackRow() {
  const tr = document.createElement("tr");
  const details = tr.insertCell();
  const provider = tr.insertCell();
  const action = tr.insertCell();
  provider.className = "provider";
  action.className = "track-actions";
  let row, track, embedded, prefetchTimer;

  const schedulePrefetch = () => {
    clearTimeout(prefetchTimer);
    if (!embedded || track?.service !== "yandex_music" || guestMode) return;
    prefetchTimer = setTimeout(() => maybePrefetchYandex(track), 120);
  };
  const cancelPrefetch = () => clearTimeout(prefetchTimer);
  tr.addEventListener("pointerenter", schedulePrefetch);
  tr.addEventListener("focusin", schedulePrefetch);
  tr.addEventListener("pointerleave", cancelPrefetch);
  tr.addEventListener("focusout", cancelPrefetch);

  function button(style, onClick, glyph) {
    const element = document.createElement("button");
    element.type = "button";
    element.className = style;
    if (glyph) element.append(icon(glyph));
    element.addEventListener("click", onClick);
    return element;
  }
  function label(element, value) {
    element.title = value;
    element.setAttribute("aria-label", value);
  }
  async function activateTrack() {
    message("library-message");
    try {
      if (embedded) {
        const active = typeof playingTrack === "function" ? playingTrack() : null;
        const canToggle = active
          && sourceKey(active) === sourceKey(track)
          && !localPlayback?.finished
          && (localPlayback?.state === "playing" || localPlayback?.state === "paused");
        if (canToggle) void controlPlayback("toggle_pause");
        else {
          const query = $("search").value.trim().toLocaleLowerCase("ru");
          const rows = visibleRows(currentRows(library), service, query, library.settings?.sort ?? "newest");
          playLibraryTrack(rows, row, track);
        }
      } else {
        await invoke("open_track", {service:track.service,trackId:track.track_id});
      }
    } catch (error) {
      message("library-message", errors[error] ?? errors.unexpected);
    }
  }
  const title = button("song", activateTrack);
  const coverButton = button("track-cover", activateTrack);
  const coverOverlay = document.createElement("span");
  coverOverlay.className = "cover-play";
  coverOverlay.setAttribute("aria-hidden", "true");
  coverOverlay.append(icon("play"));
  const image = document.createElement("img");
  image.alt = "";
  image.referrerPolicy = "no-referrer";
  coverButton.append(image, coverOverlay);
  const text = document.createElement("div");
  text.className = "track-text";
  const artist = document.createElement("span");
  const album = document.createElement("span");
  artist.className = album.className = "artist";
  text.append(title,artist,album);
  const info = document.createElement("div");
  info.className = "track-details";
  info.append(coverButton,text);
  details.append(info);
  const nameNode = document.createTextNode("");
  provider.append(nameNode);

  const enqueueButton = button("plain enqueue", () => enqueue(row,track,false),"queue");
  const more = button("plain more-actions",()=>trackOptions(track,row),"menu");
  action.append(enqueueButton,more);

  function show(selected) {
    track = selected;
    const name = providers[track.service];
    embedded = embeddedProviders.has(track.service) && !guestMode;
    tr.dataset.sourceKey = sourceKey(track);
    tr.dataset.embedded = embedded ? "true" : "false";
    tr.dataset.trackTitle = track.title;
    tr.dataset.providerName = name;
    const actionLabel = (embedded ? "Воспроизвести" : "Открыть в сервисе") + " «" + track.title + "» · " + name;
    label(title, actionLabel);
    label(coverButton, actionLabel);
    localText(title,track.title);
    const description = [track.album,track.version,track.duration ? localTime(track.duration/1000) : ""].filter(Boolean).join(" · ");
    for (const [line,value] of [[artist,track.artist || ""],[album,description]]) {
      localText(line,value);
      line.title = value;
      line.hidden = !value;
    }
    bindCover(image,track);
    if (row.sources.length === 1) {
      if (!nameNode.parentNode) provider.replaceChildren(nameNode);
      nameNode.data = name;
    }
    label(enqueueButton,"В конец очереди · " + track.title);
    label(more,"Действия · " + track.title);
    if (typeof syncRowPlayback === "function") syncRowPlayback(tr);
  }

  tr.bindRecording = next => {
    row = next;
    if (row.sources.length > 1) {
      const select = document.createElement("select");
      select.setAttribute("aria-label", "Источник для «" + row.track.title + "»");
      row.sources.forEach((source, i) => select.add(new Option(providers[source.service], String(i),false,source === row.track)));
      select.addEventListener("change", () => show(row.sources[select.selectedIndex]));
      provider.replaceChildren(select);
    }
    show(row.track);
  };
  return tr;
}
