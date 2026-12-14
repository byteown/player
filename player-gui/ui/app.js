"use strict";

const invoke = window.__TAURI__.core.invoke;
const $ = (id) => document.getElementById(id);
const signinForm = $("signin-form");
const addForm = $("add-form");
const addDialog = $("add-dialog");
const guestNotice = $("guest-notice");
const settingsDialog = $("settings-dialog");
const connectionsDialog = $("connections-dialog");
const providers = {
  spotify: "Spotify",
  yandex_music: "Яндекс Музыка",
  youtube: "YouTube",
};
const errors = {
  invalid_credentials: "Проверь логин и пароль.",
  invalid_registration: "Проверь требования к логину и паролю.",
  login_unavailable: "Не удалось создать аккаунт с таким логином. Выбери другой или войди.",
  guest_unavailable: "Не удалось открыть локальную библиотеку. Попробуй ещё раз.",
  signed_out: "Сессия истекла. Войди снова.",
  session_storage: "Не удалось получить доступ к защищённому хранилищу Windows.",
  account_storage: "Не удалось открыть хранилище изменений. Проверь доступ к папке данных Player.",
  spotify_configuration: "Укажи Client ID Spotify в настройках запуска Player.",
  spotify_disconnected: "Spotify не подключён или авторизация прервана.",
  spotify_unavailable: "Не удалось связаться со Spotify или прочитать библиотеку.",
  spotify_rate_limited: "Spotify временно ограничил запросы. Повтори позже.",
  yandex_configuration: "Укажи Client ID Яндекс Музыки в настройках запуска Player.",
  yandex_disconnected: "Яндекс Музыка не подключена или авторизация прервана.",
  yandex_unavailable: "Не удалось связаться с Яндекс Музыкой или прочитать библиотеку.",
  yandex_rate_limited: "Яндекс Музыка временно ограничила запросы. Повтори позже.",
  yandex_conflict: "Библиотека изменилась во время импорта. Обнови её и попробуй снова.",
  spotify_conflict: "Библиотека изменилась во время импорта. Обнови её и попробуй снова.",
  youtube_configuration: "Настрой OAuth-клиент Google для компьютера.",
  youtube_disconnected: "YouTube не подключён или вход отменён.",
  youtube_unavailable: "Не удалось получить данные YouTube. Проверь доступ приложения и сеть.",
  youtube_rate_limited: "YouTube временно ограничил запросы. Повтори позже.",
  youtube_incomplete: "Не удалось подтвердить полный список лайков YouTube. Библиотека сохранена без изменений.",
  youtube_conflict: "Библиотека изменилась во время импорта. Повтори попытку.",
  invalid_track: "Проверь название и ссылку на трек Spotify, Яндекс Музыки или YouTube.",
  unavailable: "Сервер недоступен. Проверь подключение и повтори.",
  too_many_requests: "Слишком много запросов. Повтори через минуту.",
  unexpected: "Не удалось выполнить запрос. Попробуй ещё раз.",
};
const numberFormat = new Intl.NumberFormat("ru");
const trackCompare = new Intl.Collator("ru", { numeric: true, sensitivity: "base" });
const sortControl = $("library-sort");
const pluralRules = new Intl.PluralRules("ru");
const trackWords = { one: "трек", few: "трека", many: "треков", other: "треков" };
const pageSize = 100;

let library = null;
let service = "all";
let visibleLimit = pageSize;
let busy = true;
let registering = false;
let guestMode = false;
let returningToGuest = false;
const embeddedProviders = new Set();
const providerCommands = { spotify: "spotify", yandex_music: "yandex", youtube: "youtube" };
for (const [service, command] of Object.entries(providerCommands)) {
  invoke(command + "_embedded_available").then((available) => {
    if (available) embeddedProviders.add(service);
    if (library) render();
  }).catch(() => {});
}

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
  element.toggleAttribute("data-local", guestMode);
}

function showSignin(text = "", createAccount = false, fromGuest = false) {
  if (youtube.active) {
    youtube.close();
    renderPlayback(null);
  }
  library = null;
  guestMode = false;
  returningToGuest = fromGuest;
  if (addDialog.open) addDialog.close();
  if (settingsDialog.open) settingsDialog.close();
  if (connectionsDialog.open) connectionsDialog.close();
  $("workspace").hidden = true;
  $("signin").hidden = false;
  $("continue-guest").textContent = fromGuest ? "Вернуться к гостевой библиотеке" : "Пользоваться без аккаунта";
  setRegistration(createAccount);
  message("signin-error", text);
  signinForm.elements.login.focus();
}

function setRegistration(enabled) {
  registering = enabled;
  const { login, password, confirmation } = signinForm.elements;
  $("signin").toggleAttribute("data-registration", enabled);
  $("auth-title").textContent = enabled ? "Создание аккаунта" : "Вход в Player";
  $("auth-description").textContent = enabled
    ? "Создай аккаунт, чтобы сохранять и синхронизировать «Лайкнутые»."
    : "Войди, чтобы открыть свой плейлист «Лайкнутые».";
  $("submit-auth").textContent = enabled ? "Зарегистрироваться" : "Войти";
  $("toggle-auth").textContent = enabled ? "Уже есть аккаунт? Войти" : "Создать аккаунт";
  $("login-hint").hidden = !enabled;
  $("password-hint").hidden = !enabled;
  $("confirm-password").hidden = !enabled;
  password.autocomplete = enabled ? "new-password" : "current-password";
  password.value = "";
  confirmation.value = "";
  confirmation.required = enabled;
  confirmation.disabled = !enabled;
  if (enabled) {
    login.setAttribute("aria-describedby", "login-hint");
    password.setAttribute("aria-describedby", "password-hint");
  } else {
    login.removeAttribute("aria-describedby");
    password.removeAttribute("aria-describedby");
  }
}

function showLibrary(login, newLibrary, local = false) {
  if (youtube.active) {
    youtube.close();
    renderPlayback(null);
  }
  library = null;
  guestMode = local;
  returningToGuest = false;
  service = "all";
  visibleLimit = pageSize;
  $("search").value = "";
  document.querySelectorAll(".filter").forEach((button) => {
    button.setAttribute("aria-pressed", String(button.dataset.service === service));
  });
  $("avatar").textContent = local ? "Г" : login[0].toLocaleUpperCase("ru");
  $("account-name").textContent = login;
  $("signin").hidden = true;
  $("workspace").hidden = false;
  message("library-message");
  setLibrary(newLibrary);
  $("search").focus();
}

function setLibrary(newLibrary, changed = false) {
  if (changed || library?.revision !== newLibrary.revision || library?.pending !== newLibrary.pending
      || library?.settings?.sort !== newLibrary.settings?.sort) {
    library = newLibrary;
    sortControl.value = newLibrary.settings?.sort ?? "newest";
    render();
  }
  if (guestMode) status("На этом устройстве");
  else if (newLibrary.pending) status(`Ожидают отправки · ${newLibrary.pending}`, newLibrary.offline);
  else if (newLibrary.offline) status("Нет связи · локальная копия", true);
  else status("Синхронизировано");
}

function render() {
  const query = $("search").value.trim().toLocaleLowerCase("ru");
  const tracks = library.tracks.map((track) => ({ ...track, own: true }));
  const keys = new Set(tracks.map((track) => `${track.service}/${track.track_id}`));
  for (const track of library.imported ?? []) {
    if (!keys.has(`${track.service}/${track.track_id}`)) tracks.push(track);
  }
  const filtered = tracks.filter((track) => (
    (service === "all" || track.service === service)
    && [track.title, track.artist].some((value) => value.toLocaleLowerCase("ru").includes(query))
  ));
  switch (library.settings?.sort ?? "newest") {
    case "newest":
      filtered.reverse();
      break;
    case "title":
      filtered.sort((a, b) => trackCompare.compare(a.title, b.title));
      break;
    case "artist":
      filtered.sort((a, b) => trackCompare.compare(a.artist, b.artist) || trackCompare.compare(a.title, b.title));
      break;
  }
  const count = tracks.length;
  $("track-count").textContent = `${numberFormat.format(count)} ${trackWords[pluralRules.select(count)]}`;
  $("results").hidden = filtered.length === 0;
  $("empty").hidden = filtered.length !== 0;
  $("empty-title").textContent = count ? "Ничего не найдено" : "Пока нет лайкнутых треков";
  if (count) {
    $("empty-copy").textContent = "Измени запрос или выбери другой сервис.";
  } else {
    $("empty-copy").textContent = guestMode
      ? "Добавь трек по ссылке, чтобы сохранить его здесь."
      : "Добавь трек по ссылке. Он появится на каждом устройстве с этим аккаунтом.";
  }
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
  const embedded = embeddedProviders.has(track.service) && !guestMode;
  title.setAttribute("aria-label", embedded
    ? `Воспроизвести «${track.title}»`
    : `Открыть «${track.title}» в ${providerName}`);
  title.addEventListener("click", async () => {
    message("library-message");
    try {
      if (embedded) await playProvider(track, providerCommands[track.service]);
      else await invoke("open_track", { service: track.service, trackId: track.track_id });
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
  remove.title = "Снять лайк Player";
  remove.setAttribute("aria-label", `Снять лайк Player с «${track.title}»`);
  remove.addEventListener("click", () => change("remove_track", {
    service: track.service,
    trackId: track.track_id,
  }, "library-message"));
  const action = row.insertCell();
  if (track.own) action.append(remove);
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
    const result = await invoke(command, { revision: library.revision, local: guestMode, ...values });
    setLibrary(result.library, true);
    if (result.conflict) {
      message(target, guestMode
        ? "Плейлист изменился в другом окне. Проверь изменения и повтори действие."
        : "Плейлист обновился на другом устройстве. Проверь изменения и повтори действие.");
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
    setLibrary(await invoke("library", { local: guestMode, force: announce }));
  } catch (error) {
    if (error === "signed_out") {
      showSignin(errors.signed_out);
    } else {
      status(guestMode ? "Локальная библиотека недоступна" : "Нет связи", true);
      if (announce) message("library-message", errors[error] ?? errors.unexpected);
    }
  } finally {
    button.disabled = false;
    busy = false;
  }
}

$("toggle-auth").addEventListener("click", () => {
  if (busy) return;
  setRegistration(!registering);
  message("signin-error");
  signinForm.elements.login.focus();
});

async function enterGuest(confirmed) {
  if (busy) return;
  busy = true;
  $("accept-guest").disabled = true;
  $("continue-guest").disabled = true;
  message(guestNotice.open ? "guest-error" : "signin-error");
  try {
    const localLibrary = await invoke("enter_guest", { confirmed });
    if (guestNotice.open) guestNotice.close();
    showLibrary("Без аккаунта", localLibrary, true);
  } catch (error) {
    if (error === "guest_notice_required" && !guestNotice.open) {
      message("guest-error");
      guestNotice.showModal();
    } else {
      message(guestNotice.open ? "guest-error" : "signin-error", errors[error] ?? errors.unexpected);
    }
  } finally {
    $("accept-guest").disabled = false;
    $("continue-guest").disabled = false;
    busy = false;
  }
}

$("continue-guest").addEventListener("click", () => enterGuest(false));
$("accept-guest").addEventListener("click", () => enterGuest(true));

signinForm.addEventListener("submit", async (event) => {
  event.preventDefault();
  if (busy) return;
  message("signin-error");
  const fields = signinForm.elements;
  const login = fields.login.value.trim();
  const password = fields.password.value;
  if (registering) {
    if (!/^[a-zA-Z0-9._-]{3,64}$/.test(login)) {
      message("signin-error", "Проверь формат логина.");
      fields.login.focus();
      return;
    }
    const length = Array.from(password).length;
    if (length < 15 || length > 256) {
      message("signin-error", "Пароль должен содержать от 15 до 256 символов.");
      fields.password.focus();
      return;
    }
    if (password !== fields.confirmation.value) {
      message("signin-error", "Пароли не совпадают.");
      fields.confirmation.focus();
      return;
    }
  }
  busy = true;
  $("submit-auth").disabled = true;
  $("toggle-auth").disabled = true;
  fields.password.value = "";
  fields.confirmation.value = "";
  try {
    const command = registering ? "register_account" : "sign_in";
    const accountLibrary = await invoke(command, { login, password });
    const fromGuest = returningToGuest;
    showLibrary(login, accountLibrary);
    if (fromGuest) {
      try {
        await invoke("leave_guest");
      } catch {
        message("library-message", "Вход выполнен. Не удалось сохранить режим запуска на этом устройстве.");
      }
    }
  } catch (error) {
    message("signin-error", errors[error] ?? errors.unexpected);
    (error === "login_unavailable" ? fields.login : fields.password).focus();
  } finally {
    $("submit-auth").disabled = false;
    $("toggle-auth").disabled = false;
    busy = false;
  }
});

$("open-settings").addEventListener("click", () => {
  if (!library || busy) return;
  $("settings-account").textContent = guestMode ? "Без аккаунта" : $("account-name").textContent;
  $("settings-local-note").hidden = !guestMode;
  $("settings-auth").hidden = !guestMode;
  $("signout").hidden = guestMode;
  $("open-connections").hidden = guestMode;
  settingsDialog.showModal();
});
$("settings-signin").addEventListener("click", () => {
  if (guestMode && !busy) showSignin("", false, true);
});
$("settings-register").addEventListener("click", () => {
  if (guestMode && !busy) showSignin("", true, true);
});

function bindConnection(prefix, label) {
  let busy = false;
  let generation = 0;
  const connect = $(prefix + "-connect");
  const reload = $(prefix + "-reload");
  const disconnect = $(prefix + "-disconnect");
  const statusText = $(prefix + "-status");
  const errorId = prefix + "-error";

  async function update() {
    const status = await invoke(prefix + "_status");
    connect.hidden = !status.configured || status.connected;
    reload.hidden = !status.connected;
    disconnect.hidden = !status.configured || !(status.account || status.connected);
    if (!status.configured) {
      statusText.textContent = prefix === "youtube" ? errors.youtube_configuration
        : "Для подключения нужен Client ID " + label + ".";
    } else if (status.account) {
      const time = status.account.last_sync_at;
      const detail = time
        ? " · импорт " + new Date(time * 1000).toLocaleString("ru")
        : " · импорт ещё не завершён";
      statusText.textContent = status.account.display_name + detail;
    } else {
      statusText.textContent = "Аккаунт не подключён.";
    }
  }

  async function run(action) {
    if (busy) return;
    busy = true;
    for (const button of [connect, reload, disconnect]) button.disabled = true;
    message(errorId);
    try {
      await action();
      if (connectionsDialog.open) await update();
    } catch (error) {
      statusText.textContent = "Не удалось обновить состояние подключения.";
      if (error !== "signed_out" && connectionsDialog.open) {
        try { await update(); } catch { /* Show the original error. */ }
      }
      message(errorId, errors[error] ?? errors.unexpected);
      if (error === "signed_out") actionError(error, errorId);
    } finally {
      busy = false;
      for (const button of [connect, reload, disconnect]) button.disabled = false;
    }
  }

  async function importLikes() {
    statusText.textContent = "Импортируем лайки…";
    await invoke(prefix + "_import");
    await refresh(true);
  }

  connectionsDialog.addEventListener("close", () => {
    generation++;
    invoke(prefix + "_cancel").catch(() => {});
  });

  connect.addEventListener("click", () => run(async () => {
    const attempt = ++generation;
    const userCode = await invoke(prefix + "_begin");
    statusText.textContent = typeof userCode === "string"
      ? "Введи код " + userCode + " на открытой странице."
      : "Подтверди подключение на открытой странице.";
    while (attempt === generation && connectionsDialog.open) {
      if (await invoke(prefix + "_finish")) {
        await importLikes();
        return;
      }
      await new Promise((resolve) => setTimeout(resolve, 750));
    }
  }));
  reload.addEventListener("click", () => run(importLikes));
  disconnect.addEventListener("click", () => run(async () => {
    await invoke(prefix + "_disconnect");
    await refresh(true);
  }));
  return () => run(async () => {});
}

const refreshSpotify = bindConnection("spotify", "Spotify");
const refreshYoutube = bindConnection("youtube", "YouTube");
const refreshYandex = bindConnection("yandex", "Яндекс Музыки");
$("open-connections").addEventListener("click", () => {
  settingsDialog.close();
  connectionsDialog.showModal();
  refreshSpotify();
  refreshYandex();
  refreshYoutube();
});

$("signout").addEventListener("click", async () => {
  if (busy || guestMode) return;
  busy = true;
  try {
    await invoke("sign_out");
    showSignin();
  } catch (error) {
    if (error === "session_storage") {
      settingsDialog.close();
      message("library-message", errors.session_storage);
    } else {
      showSignin("Ты вышел из приложения. Сервер не подтвердил завершение сессии.");
    }
  } finally {
    busy = false;
  }
});

$("refresh").addEventListener("click", () => refresh(true));
sortControl.addEventListener("change", async () => {
  if (!library || busy) {
    sortControl.value = library?.settings?.sort ?? "newest";
    return;
  }
  busy = true;
  sortControl.disabled = true;
  try {
    const updated = await invoke("set_library_sort", { sort: sortControl.value, local: guestMode });
    visibleLimit = pageSize;
    setLibrary(updated, true);
  } catch (error) {
    sortControl.value = library?.settings?.sort ?? "newest";
    actionError(error, "library-message");
  } finally {
    busy = false;
    sortControl.disabled = false;
  }
});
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
  if (!document.hidden && !guestMode) refresh();
}, 12_000);

async function restoreStartup() {
  try {
    if (await invoke("guest_active")) {
      showLibrary("Без аккаунта", await invoke("enter_guest", { confirmed: false }), true);
    } else {
      const restored = await invoke("restore_session");
      if (restored) showLibrary(restored.login, restored.library);
      else showSignin();
    }
  } catch (error) {
    showSignin(errors[error] ?? errors.unexpected);
  } finally {
    busy = false;
  }
}

window.addEventListener("DOMContentLoaded", restoreStartup, {once:true});
