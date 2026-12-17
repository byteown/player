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
  youtube: "YouTube Music",
};
const errors = {
  invalid_credentials: "Проверь логин и пароль.",
  invalid_registration: "Проверь требования к логину и паролю.",
  login_unavailable: "Не удалось создать аккаунт с таким логином. Выбери другой или войди.",
  guest_unavailable: "Не удалось открыть локальную библиотеку. Попробуй ещё раз.",
  signed_out: "Сессия истекла. Войди снова.",
  session_storage: "Не удалось получить доступ к системному хранилищу учётных данных. Проверь, что оно доступно и разблокировано.",
  account_storage: "Не удалось открыть хранилище изменений. Проверь доступ к папке данных Player.",
  invalid_server_url: "Укажи адрес HTTPS или локальный HTTP (127.0.0.1 / localhost).",
  server_locked: "Адрес сервера задан переменной PLAYER_GUI_SERVER_URL.",
  server_sign_out_required: "Чтобы сменить сервер, сначала выйди из аккаунта.",
  provider_config_locked: "Параметры подключения заданы переменными окружения.",
  spotify_configuration: "Укажи корректный Client ID Spotify в настройках подключения.",
  spotify_disconnected: "Spotify не подключён или авторизация прервана.",
  spotify_unavailable: "Не удалось связаться со Spotify. Проверь сеть и повтори попытку.",
  spotify_incomplete: "Spotify вернул неполные данные или аккаунт изменился. Лайки сохранены. Повтори импорт.",
  spotify_access_denied: "Spotify отказал в доступе. Проверь права приложения и подключи аккаунт заново.",
  spotify_rate_limited: "Spotify временно ограничил запросы. Повтори позже.",
  spotify_import_rate_limited: "Вход выполнен, но Spotify временно ограничил общий Client ID для Web API. Повтори импорт позже или укажи свой Client ID в «Расширенных настройках».",
  yandex_configuration: "Укажи корректный Client ID (и при необходимости Client Secret) Яндекс Музыки в настройках подключения.",
  yandex_disconnected: "Яндекс Музыка не подключена или авторизация прервана.",
  yandex_unavailable: "Не удалось связаться с Яндекс Музыкой или прочитать библиотеку.",
  yandex_rate_limited: "Яндекс Музыка временно ограничила запросы. Повтори позже.",
  yandex_track_unavailable: "Этот трек недоступен в Яндекс Музыке для текущего аккаунта.",
  yandex_conflict: "Библиотека изменилась во время импорта. Обнови её и попробуй снова.",
  playback_device: "Не удалось открыть устройство вывода звука.",
  spotify_conflict: "Библиотека изменилась во время импорта. Обнови её и попробуй снова.",
  youtube_configuration: "Настрой OAuth-клиент Google или сбрось к встроенному входу.",
  youtube_disconnected: "YouTube Music не подключён или вход отменён.",
  youtube_unavailable: "Не удалось получить данные YouTube Music. Проверь подключение и сеть.",
  youtube_rate_limited: "YouTube временно ограничил запросы. Повтори позже.",
  youtube_incomplete: "Не удалось подтвердить полный список лайков YouTube Music. Библиотека сохранена без изменений.",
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
  invoke(command + "_embedded_available").then(async (available) => {
    if (available) {
      embeddedProviders.add(service);
      if (service === "youtube") {
        const origin = await invoke("youtube_frame_origin").catch(() => null);
        if (origin) youtube.setOrigin(origin);
      }
    }
    if (library) render();
  }).catch(() => {});
}

const defaultServerUrl = "http://127.0.0.1:8080";
let serverStatus = { url: defaultServerUrl, locked: false };

function setServerMessage(id, text = "", ok = false) {
  const element = $(id);
  element.toggleAttribute("data-ok", ok);
  message(id, text);
}

function renderServerConfig(status = serverStatus) {
  serverStatus = status;
  $("signin-server-label").textContent = status.url;
  $("settings-server-label").textContent = status.locked
    ? status.url + " (задан при запуске)" : status.url;
  const signinInput = $("signin-server-url");
  if (document.activeElement !== signinInput) signinInput.value = status.url;
  for (const id of ["signin-server-url", "signin-server-save", "signin-server-reset"]) {
    $(id).disabled = status.locked;
  }
  $("signin-server-reset").hidden = status.locked || status.url === defaultServerUrl;
  if (status.locked) setServerMessage("signin-server-message", errors.server_locked);

  const canEditInSettings = !status.locked && guestMode;
  $("settings-server-form").hidden = !canEditInSettings;
  const settingsInput = $("settings-server-url");
  if (canEditInSettings && document.activeElement !== settingsInput) settingsInput.value = status.url;
  $("settings-server-reset").hidden = !canEditInSettings || status.url === defaultServerUrl;
  const note = $("settings-server-note");
  note.hidden = canEditInSettings;
  if (!canEditInSettings) {
    note.textContent = status.locked ? errors.server_locked : errors.server_sign_out_required;
  }
}

async function loadServerConfig() {
  try {
    renderServerConfig(await invoke("server_config"));
  } catch {
    renderServerConfig(serverStatus);
  }
}

function bindServerControls(prefix) {
  const input = $(prefix + "-server-url");
  const check = $(prefix + "-server-check");
  const save = $(prefix + "-server-save");
  const reset = $(prefix + "-server-reset");
  const msgId = prefix + "-server-message";

  async function runServerAction(action) {
    for (const btn of [check, save, reset]) btn.disabled = true;
    setServerMessage(msgId);
    try {
      await action();
    } catch (error) {
      setServerMessage(msgId, errors[error] ?? errors.unexpected);
    } finally {
      check.disabled = false;
      save.disabled = serverStatus.locked;
      reset.disabled = serverStatus.locked;
    }
  }

  check.addEventListener("click", () => runServerAction(async () => {
    const candidate = input.value.trim() || serverStatus.url;
    const healthy = await invoke("check_server_health", { url: candidate });
    setServerMessage(msgId, healthy ? "Сервер доступен." : "Сервер ответил ошибкой.", healthy);
  }));
  save.addEventListener("click", () => runServerAction(async () => {
    const updated = await invoke("set_server_url", { url: input.value });
    renderServerConfig(updated);
    setServerMessage(msgId, "Адрес сервера сохранён.", true);
  }));
  reset.addEventListener("click", () => runServerAction(async () => {
    const updated = await invoke("set_server_url", { url: defaultServerUrl });
    renderServerConfig(updated);
    setServerMessage(msgId, "Восстановлен адрес по умолчанию.", true);
  }));
}
bindServerControls("signin");
bindServerControls("settings");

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
  if (flow) { stopFlow(); void controlPlayback("close"); }
  detachQueue();
  clearQueue();
  clearRows();
  library = null;
  guestMode = false;
  returningToGuest = fromGuest;
  if ($("track-options").open) $("track-options").close();
  if (addDialog.open) addDialog.close();
  if (settingsDialog.open) settingsDialog.close();
  if (connectionsDialog.open) connectionsDialog.close();
  clearTimeout(initialProviderSyncTimer);
  initialProviderSyncTimer = null;
  $("workspace").hidden = true;
  $("signin").hidden = false;
  indexPanelTracks();
  renderPlayback(localPlayback);
  $("continue-guest").textContent = fromGuest ? "Вернуться к гостевой библиотеке" : "Пользоваться без аккаунта";
  setRegistration(createAccount);
  setServerMessage("signin-server-message", serverStatus.locked ? errors.server_locked : "");
  renderServerConfig(serverStatus);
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
  if (flow) { stopFlow(); void controlPlayback("close"); }
  detachQueue();
  clearQueue();
  clearRows();
  library = null;
  guestMode = local;
  returningToGuest = false;
  service = "all";
  visibleLimit = pageSize;
  $("search").value = "";
  document.querySelectorAll("#providers .filter").forEach((button) => {
    button.setAttribute("aria-pressed", String(button.dataset.service === service));
  });
  $("avatar").textContent = local ? "Г" : login[0].toLocaleUpperCase("ru");
  $("account-name").textContent = login;
  $("nav-connections").hidden = local;
  $("signin").hidden = true;
  $("workspace").hidden = false;
  message("library-message");
  setLibrary(newLibrary);
  void restoreQueue(local ? null : login);
  clearTimeout(initialProviderSyncTimer);
  initialProviderSyncTimer = local ? null : setTimeout(() => { void syncProviders(); }, 5_000);
  $("search").focus();
}

function setLibrary(newLibrary, changed = false) {
  if (changed || library?.revision !== newLibrary.revision || library?.pending !== newLibrary.pending
      || library?.settings?.sort !== newLibrary.settings?.sort) {
    library = newLibrary;
    indexPanelTracks();
    renderPlayback(localPlayback);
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
  const rowsByRecording = currentRows(library);
  const filtered = visibleRows(rowsByRecording, service, query, library.settings?.sort ?? "newest");
  const count = rowsByRecording.filter(row => !row.hidden).length;
  $("filter-hidden").hidden = guestMode;
  $("filter-own").hidden = guestMode;
  $("track-count").textContent = `${numberFormat.format(count)} ${trackWords[pluralRules.select(count)]}`;
  $("results").hidden = filtered.length === 0;
  $("empty").hidden = filtered.length !== 0;
  $("empty-title").textContent = count ? "Ничего не найдено" : "Пока нет лайкнутых треков";
  if (service === "hidden" && !query) {
    $("empty-title").textContent = "Нет скрытых записей";
    $("empty-copy").textContent = "Здесь появятся записи, скрытые на этом устройстве.";
  } else if (!count && rowsByRecording.length) {
    $("empty-title").textContent = "Все записи скрыты";
    $("empty-copy").textContent = "Открой «Скрытые», чтобы вернуть записи.";
  } else if (count) {
    $("empty-copy").textContent = "Измени запрос или выбери другой сервис.";
  } else {
    $("empty-copy").textContent = guestMode
      ? "Добавь трек по ссылке, чтобы сохранить его здесь."
      : "Добавь трек по ссылке. Он появится на каждом устройстве с этим аккаунтом.";
  }
  const body = $("tracks");
  const countShown = Math.min(visibleLimit,filtered.length);
  while (body.childElementCount > countShown) {
    const row = body.lastElementChild;
    coverObserver?.unobserve(row.querySelector("img"));
    row.remove();
  }
  for (let i=0; i<countShown; i++) {
    const row = body.children[i] ?? body.appendChild(trackRow());
    row.bindRecording(filtered[i]);
  }
  $("show-more").hidden = visibleLimit >= filtered.length;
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
    const revision = !guestMode && !announce && !library.pending ? library.revision : null;
    const updated = await invoke("library", {local:guestMode, force:announce, revision});
    if (updated) setLibrary(updated);
    else status("Синхронизировано");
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
    if (length < 8 || length > 256) {
      message("signin-error", "Пароль должен содержать от 8 до 256 символов.");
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
  setServerMessage("settings-server-message");
  renderServerConfig(serverStatus);
  void loadServerConfig();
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
  const serviceName = prefix === "yandex" ? "yandex_music" : prefix;
  const connect = $(prefix + "-connect");
  const reload = $(prefix + "-reload");
  const disconnect = $(prefix + "-disconnect");
  const statusText = $(prefix + "-status");
  const errorId = prefix + "-error";
  const clientIdInput = $(prefix + "-client-id");
  const clientSecretInput = $(prefix + "-client-secret");
  const saveConfigBtn = $(prefix + "-config-save");
  const clearConfigBtn = $(prefix + "-config-clear");
  const configNote = $(prefix + "-config-note");
  const youtubeCookiesInput = prefix === "youtube" ? $("youtube-cookies-input") : null;
  const youtubeCookiesSave = prefix === "youtube" ? $("youtube-cookies-save") : null;
  const youtubeCookieBox = prefix === "youtube" ? $("youtube-cookie-box") : null;
  const yandexTokenInput = prefix === "yandex" ? $("yandex-token-input") : null;
  const yandexTokenSubmit = prefix === "yandex" ? $("yandex-token-submit") : null;
  const yandexTokenBox = prefix === "yandex" ? $("yandex-token-box") : null;
  let envLocked = false;

  function applyStatus(status) {
    envLocked = Boolean(status.env_locked);
    const usingDefault = Boolean(status.using_default);
    connect.hidden = status.connected;
    reload.hidden = !status.connected;
    disconnect.hidden = !(status.account || status.connected);
    if (status.connected) {
      if (youtubeCookieBox) youtubeCookieBox.hidden = true;
      if (yandexTokenBox) yandexTokenBox.hidden = true;
    }
    if (status.account) {
      const time = status.account.last_sync_at;
      const detail = time
        ? " · импорт " + new Date(time * 1000).toLocaleString("ru")
        : " · импорт ещё не завершён";
      statusText.textContent = status.account.display_name + detail;
    } else {
      statusText.textContent = "Войди в аккаунт " + label + ", чтобы импортировать лайки.";
    }
    if (envLocked) {
      configNote.textContent = "Свой OAuth-клиент задан переменными окружения" +
        (status.client_id_hint ? " (" + status.client_id_hint + ")" : "") + ".";
      configNote.hidden = false;
    } else if (status.client_id_hint) {
      configNote.textContent = "Сохранён свой Client ID: " + status.client_id_hint +
        (status.has_secret ? " · Client Secret сохранён" : "");
      configNote.hidden = false;
    } else {
      configNote.textContent = "";
      configNote.hidden = true;
    }
    clientIdInput.disabled = envLocked;
    if (clientSecretInput) {
      clientSecretInput.disabled = envLocked;
      clientSecretInput.placeholder = status.has_secret
        ? "Сохранён в защищённом хранилище"
        : (prefix === "youtube" ? "Обязательно для OAuth" : "Необязательно");
    }
    if (youtubeCookieBox && (!usingDefault || status.connected)) youtubeCookieBox.hidden = true;
    if (yandexTokenBox && (!usingDefault || status.connected)) yandexTokenBox.hidden = true;
    saveConfigBtn.disabled = envLocked;
    clearConfigBtn.disabled = envLocked;
    clearConfigBtn.hidden = envLocked || usingDefault;
  }

  async function update() {
    const available = embeddedProviders.has(serviceName);
    $(prefix + "-features").textContent = available
      ? "Импорт лайков · встроенный плеер" : "Импорт лайков · открытие в сервисе";
    applyStatus(await invoke(prefix + "_status"));
  }

  async function run(action) {
    if (busy) return;
    busy = true;
    const buttons = [connect, reload, disconnect, saveConfigBtn, clearConfigBtn];
    if (youtubeCookiesSave) buttons.push(youtubeCookiesSave);
    if (yandexTokenSubmit) buttons.push(yandexTokenSubmit);
    for (const button of buttons) button.disabled = true;
    statusText.textContent = "Проверяем подключение…";
    message(errorId);
    try {
      const outcome = await action();
      if (connectionsDialog.open && outcome !== "manual") await update();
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
      if (youtubeCookiesSave) youtubeCookiesSave.disabled = false;
      if (yandexTokenSubmit) yandexTokenSubmit.disabled = false;
      saveConfigBtn.disabled = envLocked;
      clearConfigBtn.disabled = envLocked;
    }
  }

  async function importLikes() {
    statusText.textContent = "Импортируем лайки…";
    try {
      await invoke(prefix + "_import");
    } catch (error) {
      if (prefix === "spotify" && error === "spotify_rate_limited") {
        throw "spotify_import_rate_limited";
      }
      throw error;
    }
    await refresh(true);
  }

  connectionsDialog.addEventListener("close", () => {
    generation++;
    if (clientSecretInput) clientSecretInput.value = "";
    if (youtubeCookiesInput) youtubeCookiesInput.value = "";
    if (youtubeCookieBox) youtubeCookieBox.hidden = true;
    if (yandexTokenInput) yandexTokenInput.value = "";
    if (yandexTokenBox) yandexTokenBox.hidden = true;
    invoke(prefix + "_cancel").catch(() => {});
  });

  if (youtubeCookiesSave && youtubeCookiesInput) {
    youtubeCookiesSave.addEventListener("click", () => run(async () => {
      const cookies = youtubeCookiesInput.value;
      youtubeCookiesInput.value = "";
      await invoke("youtube_connect_cookies", { cookies });
      if (youtubeCookieBox) youtubeCookieBox.hidden = true;
      await update();
      await importLikes();
    }));
    youtubeCookiesInput.addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        event.preventDefault();
        youtubeCookiesSave.click();
      }
    });
  }

  if (yandexTokenSubmit && yandexTokenInput) {
    yandexTokenSubmit.addEventListener("click", () => run(async () => {
      const input = yandexTokenInput.value;
      yandexTokenInput.value = "";
      await invoke("yandex_connect_token", { input });
      if (yandexTokenBox) yandexTokenBox.hidden = true;
      await update();
      await importLikes();
    }));
    yandexTokenInput.addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        event.preventDefault();
        yandexTokenSubmit.click();
      }
    });
  }

  saveConfigBtn.addEventListener("click", () => run(async () => {
    const clientId = clientIdInput.value;
    const clientSecret = clientSecretInput ? clientSecretInput.value : null;
    if (clientSecretInput) clientSecretInput.value = "";
    await invoke("save_provider_config", {
      service: serviceName,
      clientId,
      clientSecret,
    });
    clientIdInput.value = "";
  }));
  clearConfigBtn.addEventListener("click", () => run(async () => {
    if (clientSecretInput) clientSecretInput.value = "";
    clientIdInput.value = "";
    await invoke("clear_provider_config", { service: serviceName });
  }));

  connect.addEventListener("click", () => run(async () => {
    const attempt = ++generation;
    const begin = await invoke(prefix + "_begin");
    if (prefix === "yandex" && begin?.mode === "browser_token") {
      if (yandexTokenBox) yandexTokenBox.hidden = false;
      statusText.textContent = "Заверши вход в браузере и вставь адрес открывшейся страницы ниже.";
      yandexTokenInput?.focus();
      return "manual";
    }
    if (prefix === "youtube" && begin?.mode === "browser_cookies") {
      if (youtubeCookieBox) youtubeCookieBox.hidden = false;
      statusText.textContent = "Войди в YouTube Music в браузере и вставь Cookie (или Copy as cURL) ниже для импорта.";
      youtubeCookiesInput?.focus();
      return "manual";
    }
    if (begin?.mode === "device" && begin.user_code) {
      statusText.textContent = "Введи код " + begin.user_code + " на открытой странице.";
    } else {
      statusText.textContent = "Заверши вход в " + label + " в открывшемся браузере…";
    }
    while (attempt === generation && connectionsDialog.open) {
      if (await invoke(prefix + "_finish")) {
        if (connectionsDialog.open) await update();
        await importLikes();
        return;
      }
      await new Promise((resolve) => setTimeout(resolve, 650));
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
const refreshYoutube = bindConnection("youtube", "YouTube Music");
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
    await flushQueue();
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
  document.querySelectorAll("#providers .filter").forEach((filter) => {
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
let syncingProviders = false;
let initialProviderSyncTimer = null;
const providerSyncIntervalMs = 60_000;

async function syncProviders() {
  if (!library || guestMode || document.hidden || syncingProviders || connectionsDialog.open) return;
  syncingProviders = true;
  try {
    const report = await invoke("sync_providers");
    if (report?.changed && library && !guestMode && !busy) {
      await refresh(false);
    }
  } catch (error) {
    if (error === "signed_out") showSignin(errors.signed_out);
  } finally {
    syncingProviders = false;
  }
}

setInterval(() => {
  if (!document.hidden && !guestMode) refresh();
}, 12_000);
setInterval(() => {
  void syncProviders();
}, providerSyncIntervalMs);

async function restoreStartup() {
  await loadServerConfig();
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
