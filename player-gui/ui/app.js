"use strict";

const invoke = window.__TAURI__.core.invoke;
const $ = (id) => document.getElementById(id);
const signinForm = $("signin-form");
const addForm = $("add-form");
const addDialog = $("add-dialog");
const providers = {
  spotify: "Spotify",
  yandex_music: "Яндекс Музыка",
  youtube: "YouTube",
};
const errors = {
  invalid_credentials: "Проверь логин и пароль.",
  signed_out: "Сессия истекла. Войди снова.",
  invalid_track: "Проверь название и ссылку на трек Spotify, Яндекс Музыки или YouTube.",
  unavailable: "Сервер недоступен. Проверь подключение и повтори.",
  too_many_requests: "Слишком много запросов. Повтори через минуту.",
  unexpected: "Не удалось выполнить запрос. Попробуй ещё раз.",
};
const numberFormat = new Intl.NumberFormat("ru");
const pluralRules = new Intl.PluralRules("ru");
const trackWords = { one: "трек", few: "трека", many: "треков", other: "треков" };
const pageSize = 100;

let library = null;
let service = "all";
let visibleLimit = pageSize;
let busy = false;

function message(id, text = "") {
  const element = $(id);
  element.textContent = text;
  element.hidden = !text;
}

function status(text, offline = false) {
  const element = $("sync-state");
  if (element.textContent !== text) {
    element.textContent = text;
  }
  element.toggleAttribute("data-offline", offline);
}

function showSignin(text = "") {
  library = null;
  if (addDialog.open) addDialog.close();
  $("workspace").hidden = true;
  $("signin").hidden = false;
  message("signin-error", text);
  signinForm.elements.login.focus();
}

function showLibrary(login, newLibrary) {
  service = "all";
  visibleLimit = pageSize;
  $("search").value = "";
  document.querySelectorAll(".filter").forEach((button) => {
    button.setAttribute("aria-pressed", String(button.dataset.service === service));
  });
  $("avatar").textContent = login[0].toLocaleUpperCase("ru");
  $("account-name").textContent = login;
  $("signin").hidden = true;
  $("workspace").hidden = false;
  message("library-message");
  setLibrary(newLibrary);
  $("search").focus();
}

function setLibrary(newLibrary) {
  if (library?.revision !== newLibrary.revision) {
    library = newLibrary;
    render();
  }
  status("Синхронизировано");
}

function render() {
  const query = $("search").value.trim().toLocaleLowerCase("ru");
  const { tracks } = library;
  const filtered = tracks.filter((track) => (
    (service === "all" || track.service === service)
    && [track.title, track.artist].some((value) => value.toLocaleLowerCase("ru").includes(query))
  ));
  const count = tracks.length;
  $("track-count").textContent = `${numberFormat.format(count)} ${trackWords[pluralRules.select(count)]}`;
  $("results").hidden = filtered.length === 0;
  $("empty").hidden = filtered.length !== 0;
  $("empty-title").textContent = count ? "Ничего не найдено" : "Пока нет лайкнутых треков";
  $("empty-copy").textContent = count
    ? "Измени запрос или выбери другой сервис."
    : "Добавь трек по ссылке. Он появится на каждом устройстве с этим аккаунтом.";
  const rows = document.createDocumentFragment();
  for (const track of filtered.slice(0, visibleLimit)) {
    rows.append(trackRow(track));
  }
  $("tracks").replaceChildren(rows);
  $("show-more").hidden = visibleLimit >= filtered.length;
}

function trackRow(track) {
  const row = document.createElement("tr");
  const details = row.insertCell();
  const title = document.createElement("button");
  title.type = "button";
  title.className = "song";
  title.textContent = track.title;
  const providerName = providers[track.service] ?? track.service;
  title.setAttribute("aria-label", `Открыть «${track.title}» в ${providerName}`);
  title.addEventListener("click", async () => {
    message("library-message");
    try {
      await invoke("open_track", { service: track.service, trackId: track.track_id });
    } catch (error) {
      message("library-message", errors[error] ?? errors.unexpected);
    }
  });
  const artist = document.createElement("span");
  artist.className = "artist";
  artist.textContent = track.artist;
  details.append(title, artist);

  const provider = row.insertCell();
  provider.className = "provider";
  provider.textContent = providerName;

  const remove = document.createElement("button");
  remove.type = "button";
  remove.className = "plain remove";
  remove.textContent = "×";
  remove.title = "Удалить из «Лайкнутых»";
  remove.setAttribute("aria-label", `Удалить «${track.title}» из лайкнутых`);
  remove.addEventListener("click", () => change("remove_track", {
    service: track.service,
    trackId: track.track_id,
  }, "library-message"));
  row.insertCell().append(remove);
  return row;
}

function actionError(error, target) {
  if (error === "signed_out") {
    showSignin(errors.signed_out);
  } else {
    if (error === "unavailable") status("Нет связи", true);
    message(target, errors[error] ?? errors.unexpected);
  }
}

async function change(command, values, target) {
  if (!library || busy) return false;
  busy = true;
  message(target);
  try {
    const result = await invoke(command, { revision: library.revision, ...values });
    setLibrary(result.library);
    if (result.conflict) {
      message(target, "Плейлист обновился на другом устройстве. Проверь изменения и повтори действие.");
      return false;
    }
    return true;
  } catch (error) {
    actionError(error, target);
    return false;
  } finally {
    busy = false;
  }
}

async function refresh(announce = false) {
  if (!library || busy) return;
  busy = true;
  const button = $("refresh");
  button.disabled = true;
  if (announce) {
    message("library-message");
    status("Обновление…");
  }
  try {
    setLibrary(await invoke("library"));
  } catch (error) {
    if (error === "signed_out") {
      showSignin(errors.signed_out);
    } else {
      status("Нет связи", true);
      if (announce) message("library-message", errors[error] ?? errors.unexpected);
    }
  } finally {
    button.disabled = false;
    busy = false;
  }
}

signinForm.addEventListener("submit", async (event) => {
  event.preventDefault();
  if (busy) return;
  busy = true;
  const button = signinForm.querySelector("button");
  button.disabled = true;
  message("signin-error");
  const login = signinForm.elements.login.value.trim();
  const password = signinForm.elements.password.value;
  signinForm.elements.password.value = "";
  try {
    showLibrary(login, await invoke("sign_in", { login, password }));
  } catch (error) {
    message("signin-error", errors[error] ?? errors.unexpected);
    signinForm.elements.password.focus();
  } finally {
    button.disabled = false;
    busy = false;
  }
});

$("signout").addEventListener("click", async () => {
  if (busy) return;
  busy = true;
  showSignin();
  try {
    await invoke("sign_out");
  } catch {
    message("signin-error", "Ты вышел из приложения. Сервер не подтвердил завершение сессии.");
  } finally {
    busy = false;
  }
});

$("refresh").addEventListener("click", () => refresh(true));
$("search").addEventListener("input", () => {
  visibleLimit = pageSize;
  render();
});
$("providers").addEventListener("click", (event) => {
  const button = event.target.closest("button[data-service]");
  if (!button) return;
  service = button.dataset.service;
  visibleLimit = pageSize;
  document.querySelectorAll(".filter").forEach((filter) => {
    filter.setAttribute("aria-pressed", String(filter === button));
  });
  render();
});
$("show-more").addEventListener("click", () => {
  visibleLimit += pageSize;
  render();
});
$("show-add").addEventListener("click", () => {
  addForm.reset();
  message("add-error");
  addDialog.showModal();
  addForm.elements.link.focus();
});
$("close-add").addEventListener("click", () => addDialog.close());
addForm.addEventListener("submit", async (event) => {
  event.preventDefault();
  if (busy) return;
  const button = addForm.querySelector("[type=submit]");
  button.disabled = true;
  const values = Object.fromEntries(new FormData(addForm));
  if (await change("add_track", values, "add-error")) {
    addDialog.close();
    $("show-add").focus();
  }
  button.disabled = false;
});

window.addEventListener("focus", () => refresh());
setInterval(() => {
  if (!document.hidden) refresh();
}, 12_000);
