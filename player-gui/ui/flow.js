"use strict";

let flow = null;

function stopFlow() {
  flow = null;
  $("flow-feedback").hidden = true;
}

function endFlow(session) {
  if (flow !== session) return;
  const anyFailure = session.model.failedServices.size > 0;
  void controlPlayback("close");
  message("library-message", anyFailure
    ? "Нет доступных рекомендаций. Проверь подключение Яндекс Музыки или YouTube."
    : "Подходящие новые записи закончились. Добавь ещё лайки или начни новый поток.");
}

async function prefetch(session) {
  if (session.loading) return session.loading;
  session.loading = (async () => {
    const first = session.model.step===0;
    let requests=0;
    while (flow === session && (session.model.pool.length < 6 || (first && requests<2))) {
      const seed = session.model.seed();
      if (!seed) break;
      try {
        requests++;
        const results = await invoke("flow_candidates", {service:seed.service,query:seed.query});
        if (flow !== session) return;
        session.model.offer(seed, results.map(({source,metadata})=>({
          service:source.service,track_id:source.track_id,title:metadata.title,
          artist:metadata.artists.join(", "),version:metadata.version,cover:metadata.cover_url,eligible:true
        })));
      } catch {
        session.model.failedServices.add(seed.service);
      }
    }
  })();
  try { await session.loading; }
  finally { session.loading = null; }
}

async function nextInFlow(session) {
  if (flow !== session || session.switching) return;
  session.switching = true;
  session.item = null;
  session.started = false;
  $("flow-feedback").hidden = true;
  if (!session.model.pool.length) {
    playbackAction++;
    youtube.close();
    await lastSwitch;
    if (flow !== session) return;
    await invoke("playback",{control:{type:"close"}}).catch(()=>{});
    if (flow !== session) return;
    renderPlayback(null,"Подбираем новые записи…");
    await prefetch(session);
  }
  if (flow !== session) return;
  const item = session.model.take();
  if (!item) return endFlow(session);
  session.item = item;
  session.switching = false;
  void prefetch(session);
  await playProvider(item.track, providerCommands[item.track.service]);
}

function flowEvent(snapshot) {
  const session = flow;
  if (!session?.item || !snapshot) return;
  if (Number.isFinite(snapshot.volume)) session.volume = snapshot.volume;
  if (snapshot.state === "playing" && !session.started) {
    session.started = true;
    session.model.started(session.item);
    $("flow-feedback").hidden = false;
    $("flow-like").disabled = false;
  }
  if (snapshot.state === "finished" || snapshot.state === "error") {
    if (snapshot.state === "finished" && session.started)
      session.model.feedback(session.item,"end");
    const item = session.item;
    queueMicrotask(() => {
      if (flow === session && session.item === item) void nextInFlow(session);
    });
  }
}

function react(action) {
  const session = flow;
  if (!session?.item || session.switching) return;
  if (session.started) session.model.feedback(session.item,action,localPlayback?.position,localPlayback?.duration);
  if (action !== "like") void nextInFlow(session);
}

$("listen-liked").addEventListener("click",()=>{
  if (!library || choosingAudio) return;
  const rows = visibleRows(currentRows(library),"all","",library.settings?.sort ?? "newest");
  if (!rows.length) return message("library-message","Добавь несколько треков в «Лайкнутые».");
  stopFlow();
  queue.clear();
  for (const row of rows) queue.add(queueSources(row,row.track));
  message("library-message");
  startEntry(queue.order[0]);
});

$("start-flow").addEventListener("click",()=>{
  if (!library || choosingAudio) return;
  if (guestMode) return message("library-message","Войди в Player и подключи музыкальный сервис.");
  const model = new DiscoveryFlow(currentRows(library),$("flow-mode").value,embeddedProviders);
  if (!model.seeds.length) return message("library-message",
    "Для потока нужны лайки с исполнителями из YouTube или Яндекс Музыки и доступный встроенный плеер.");
  message("library-message");
  if (queue.active && queueRun) {
    resumeEntry = queue.current;
    resumePosition = queuePosition;
  }
  queueRun = null;
  playbackAction++;
  youtube.close();
  const session = flow = {model, volume:localPlayback?.volume ?? queueVolume, started:false, switching:false, item:null, loading:null};
  void nextInFlow(session).catch(()=>endFlow(session));
});

$("flow-less").addEventListener("click",()=>react("less"));
$("flow-like").addEventListener("click",async()=>{
  if (!flow?.started || busy) return;
  const session = flow;
  const item = session.item;
  const {service,track_id,title,artist} = item.track;
  if (await change("like_source",{track:{service,track_id,title,artist}},"library-message")) {
    if (session === flow) {
      session.model.feedback(item,"like");
      if (session.item === item) $("flow-like").disabled = true;
    }
  }
});
