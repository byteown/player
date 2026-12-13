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
  invalid_registration: "Проверь требования к логину и паролю.",
  login_unavailable: "Не удалось создать аккаунт с таким логином. Выбери другой или войди.",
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
let registering = false;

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
  setRegistration(false);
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

$("toggle-auth").addEventListener("click", () => {
  if (busy) return;
  setRegistration(!registering);
  message("signin-error");
  signinForm.elements.login.focus();
});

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
    showLibrary(login, await invoke(command, { login, password }));
  } catch (error) {
    message("signin-error", errors[error] ?? errors.unexpected);
    (error === "login_unavailable" ? fields.login : fields.password).focus();
  } finally {
    $("submit-auth").disabled = false;
    $("toggle-auth").disabled = false;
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
