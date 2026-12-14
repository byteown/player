"use strict";

const queue = new PlaybackQueue();
const queueDialog = $("queue-dialog");
let queueRun = null;

function drawQueue() {
  $("queue-size").textContent = String(queue.order.length);
  $("queue-shuffle").setAttribute("aria-pressed", String(queue.shuffle));
  $("queue-repeat").textContent = {off:"Без повтора", one:"Повтор трека", all:"Повтор очереди"}[queue.repeat];
  $("queue-empty").hidden = queue.order.length !== 0;
  $("queue-clear").disabled = queue.order.length === 0;
  if (queue.active) {
    $("local-prev").disabled = !queue.neighbor(-1);
    $("local-next").disabled = !queue.neighbor(1);
  }
  if (!queueDialog.open) return;
  const items = document.createDocumentFragment();
  for (const [index,entry] of queue.order.entries()) {
    const li = document.createElement("li");
    const first = entry.sources[0];
    const label = first.title + " · " + (providers[first.service] || "Файл");
    if (entry === queue.current) li.setAttribute("aria-current","true");
    function action(text, title, handler, disabled = false) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "plain";
      btn.textContent = text;
      btn.title = title;
      btn.setAttribute("aria-label", title);
      btn.disabled = disabled;
      btn.addEventListener("click",handler);
      li.append(btn);
    }
    action(label,"Воспроизвести " + label, () => {
      queueDialog.close();
      startEntry(entry);
    });
    action("↑","Выше · "+first.title,()=>{queue.move(entry,-1);drawQueue();},index===0);
    action("↓","Ниже · "+first.title,()=>{queue.move(entry,1);drawQueue();},index===queue.order.length-1);
    action("×","Убрать · "+first.title,()=>{
      if (queue.current === entry) stopQueue();
      queue.remove(entry);
      drawQueue();
    });
    items.append(li);
  }
  $("queue-list").replaceChildren(items);
}

function queueSources(row, selected) {
  return [selected,...row.sources.filter(source => source !== selected)];
}
function enqueue(row, selected, next) {
  queue.add(queueSources(row, selected),next);
  drawQueue();
  message("library-message", next ? "Запись добавлена следующей." : "Запись добавлена в очередь.");
}

function stopQueue() {
  queueRun = null;
  queue.current = null;
  void controlPlayback("close");
}

function clearQueue() {
  if (queue.active) stopQueue();
  queue.clear();
  if (queueDialog.open) queueDialog.close();
  drawQueue();
}

function startEntry(entry, attempted = new Set()) {
  if (!entry || attempted.has(entry) || choosingAudio || !queue.select(entry)) return;
  attempted.add(entry);
  const run = queueRun = {entry, attempted, sources:entry.sources.filter(t =>
    t.service === "local" || (embeddedProviders.has(t.service) && (!guestMode || t.service === "youtube"))
  ), pending:false};
  drawQueue();
  trySource(run);
}

function trySource(run) {
  if (run !== queueRun) return;
  const source = run.sources.shift();
  if (!source) {
    const next = queue.neighbor(1);
    if (next && !run.attempted.has(next)) {
      message("library-message","Пропущена недоступная запись «" + run.entry.sources[0].title + "».");
      setTimeout(() => { if (queueRun === run) startEntry(next,run.attempted); }, 0);
    } else {
      stopQueue();
      message("library-message","Нет доступных источников. Проверь подключения и выбери другую запись.");
    }
    return;
  }
  run.pending = false;
  void playProvider(source, source.service === "local" ? "local" : providerCommands[source.service]);
}

function queueEvent(snapshot) {
  const run = queueRun;
  if (!run || run.pending || !snapshot) return;
  if (snapshot.state === "error") {
    run.pending = true;
    queueMicrotask(() => trySource(run));
  } else if (snapshot.state === "finished") {
    const next = queue.neighbor(1,true);
    if (!next) return;
    run.pending = true;
    queueMicrotask(() => { if (queueRun === run) startEntry(next); });
  }
}

$("open-queue").addEventListener("click",()=>{queueDialog.showModal();drawQueue();});
$("queue-clear").addEventListener("click",clearQueue);
$("queue-shuffle").addEventListener("click",()=>{queue.setShuffle(!queue.shuffle);drawQueue();});
$("queue-repeat").addEventListener("click",()=>{queue.cycleRepeat();drawQueue();});
