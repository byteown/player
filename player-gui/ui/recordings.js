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
  cachedRows = cachedHidden = cachedView = null;
}
function searchable(sources, hidden) {
  const search = sources.flatMap(t => [t.title, t.artist, t.album, t.version]).join("\n").toLocaleLowerCase("ru");
  return {sources, hidden, search};
}
function libraryRows(view) {
  if (!view.recordings?.length) {
    return view.tracks.map(track => searchable([{...track, own:true}], false));
  }
  const hidden = new Set(view.hidden.map(sourceKey));
  return view.recordings.map(({sources}) => {
    const tracks = sources.map(({track:{source, metadata}, own, imported}) => ({
      service:source.service, track_id:source.track_id,
      title:metadata.title, artist:metadata.artists.join(", "),
      album:metadata.album, version:metadata.version, duration:metadata.duration_ms,
      cover:metadata.cover_url, own, imported
    }));
    return searchable(tracks, tracks.some(track => track.imported && hidden.has(sourceKey(track))));
  });
}

function selectedSource(row, filter) {
  if (filter === "own") return row.sources.find(track => track.own);
  return row.sources.find(track => track.service === filter)
    ?? row.sources.find(track => embeddedProviders.has(track.service))
    ?? row.sources[0];
}

function visibleRows(rows, filter, query, sort) {
  const result = [];
  for (const row of rows) {
    if (row.hidden !== (filter === "hidden")) continue;
    if (filter === "own" && !row.sources.some(t => t.own)) continue;
    if (providers[filter] && !row.sources.some(t => t.service === filter)) continue;
    if (query && !row.search.includes(query)) continue;
    result.push({...row, track:selectedSource(row, filter)});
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
    message("library-message", row.hidden ? "Запись возвращена в «Лайкнутые»."
      : "Запись скрыта на этом устройстве. Вернуть её можно в разделе «Скрытые».");
  } catch (error) {
    actionError(error,"library-message");
  } finally {
    busy = false;
  }
}

function trackRow(row) {
  const tr = document.createElement("tr");
  const details = tr.insertCell();
  const provider = tr.insertCell();
  const action = tr.insertCell();
  provider.className = "provider";
  action.className = "track-actions";

  function button(label, text, style, onClick) {
    const element = document.createElement("button");
    element.type = "button";
    element.className = style;
    element.textContent = text;
    element.title = label;
    element.setAttribute("aria-label", label);
    element.addEventListener("click", onClick);
    return element;
  }

  function show(track) {
    const name = providers[track.service];
    const embedded = embeddedProviders.has(track.service) && (!guestMode || track.service === "youtube");
    const label = embedded ? "Воспроизвести" : "Открыть в сервисе";
    const title = button(label + " «" + track.title + "» · " + name, track.title, "song", async () => {
      message("library-message");
      try {
        if (embedded) startEntry(queue.add(queueSources(row,track),true));
        else await invoke("open_track", {service:track.service,trackId:track.track_id});
      } catch (error) {
        message("library-message", errors[error] ?? errors.unexpected);
      }
    });
    const text = document.createElement("div");
    text.className = "track-text";
    text.append(title);
    for (const value of [track.artist, [track.album,track.version,
      track.duration ? localTime(track.duration/1000) : ""].filter(Boolean).join(" · ")]) {
      if (!value) continue;
      const line = document.createElement("span");
      line.className = "artist";
      line.textContent = value;
      line.title = value;
      text.append(line);
    }
    const info = document.createElement("div");
    info.className = "track-details";
    const cover = track.cover || row.sources.find(s => s.cover)?.cover;
    if (cover) {
      const image = document.createElement("img");
      image.alt = "";
      image.referrerPolicy = "no-referrer";
      image.loading = "lazy";
      image.addEventListener("error", () => image.remove(), {once:true});
      image.src = cover;
      info.append(image);
    }
    info.append(text);
    details.replaceChildren(info);

    const origin = [track.own && "Player", track.imported && name].filter(Boolean).join(", ");
    const note = document.createElement("span");
    note.className = "like-origin";
    note.textContent = "Лайк · " + origin;
    if (row.sources.length === 1) provider.replaceChildren(name, note);
    else {
      const select = document.createElement("select");
      select.setAttribute("aria-label", "Источник для «" + track.title + "»");
      row.sources.forEach((source, i) => {
        const option = new Option(providers[source.service], String(i));
        option.selected = source === track;
        select.add(option);
      });
      select.addEventListener("change", () => {
        show(row.sources[select.selectedIndex]);
        provider.querySelector("select").focus();
      });
      provider.replaceChildren(select,note);
    }

    const like = button((track.own ? "Снять лайк Player" : "Поставить лайк Player") + " · " + track.title,
      track.own ? "♥" : "♡","plain like", () => {
        const {service,track_id,title,artist} = track;
        if (track.own) change("remove_track",{service,trackId:track_id},"library-message");
        else change("like_source",{track:{service,track_id,title,artist}},"library-message");
      });
    like.setAttribute("aria-pressed",String(track.own));
    action.replaceChildren(like);
    action.append(
      button("В конец очереди · " + track.title, "В очередь", "plain enqueue", () => enqueue(row,track,false)),
      button("Слушать следующим · " + track.title, "Следом", "plain insert-next", () => enqueue(row,track,true))
    );
    if (!guestMode && row.sources.some(s => s.imported)) {
      action.append(button(row.hidden ? "Вернуть запись в библиотеку" : "Скрыть запись на этом устройстве",
        row.hidden ? "Вернуть" : "Скрыть","plain visibility", () => toggleHidden(row)));
    }
  }
  show(row.track);
  return tr;
}
