// Thin view: Rust does the work and sends events; this renders them.
const { invoke, Channel } = window.__TAURI__.core;
const $ = (id) => document.getElementById(id);
const MAX_LOG_LINES = 2000;

let signedIn = false;
let busy = false;
let stage = "";
const setStage = (text, files) => { stage = text; $("stage").textContent = files ? `${text} (${files} files)` : text; };

function render() {
  $("play").disabled = busy || !signedIn;
  $("verify").disabled = busy || !signedIn;
  $("bar").classList.toggle("on", busy);
}

function who(name) {
  signedIn = !!name;
  const el = $("who");
  el.replaceChildren();
  if (name) {
    const out = Object.assign(document.createElement("button"), { className: "link", textContent: "Sign out" });
    out.onclick = async () => { await invoke("logout"); who(null); say("Signed out."); };
    el.append(name, out);
  } else {
    const inn = Object.assign(document.createElement("button"), { textContent: "Sign in with Microsoft" });
    inn.onclick = signIn;
    el.append(inn);
  }
  render();
}

// One line in the message box. Text only, never HTML: the content comes from mods and servers.
function say(text, cls = "notice") {
  const p = Object.assign(document.createElement("p"), { className: cls, textContent: text });
  $("box").append(p);
}
const clearBox = () => $("box").replaceChildren();

function log(text, cls = "") {
  const log = $("log");
  const stick = log.scrollTop + log.clientHeight >= log.scrollHeight - 20;
  const line = Object.assign(document.createElement("div"), { className: cls || (text.match(/^\[(\w+)\]/)?.[1] ?? ""), textContent: text });
  log.append(line);
  while (log.childElementCount > MAX_LOG_LINES) log.firstChild.remove();
  if (stick) log.scrollTop = log.scrollHeight;
}

// Events from Rust, in order. Same handler for every long command.
function channel() {
  const ch = new Channel();
  ch.onmessage = ({ event, data }) => {
    switch (event) {
      case "stage": setStage(data); break;
      case "files": if (data) setStage(stage, data); break;
      case "notice": say(data, "notice"); break;
      case "issue": say(data.message, data.error ? "error" : "warning"); break;
      case "log": log(data.text, data.err ? "err" : ""); break;
      case "crash": say(`The game crashed: ${data.summary}`, "error"); say(`Report: ${data.path}`, "notice"); break;
      case "deviceCode": {
        clearBox();
        say("Sign in in your browser (it should have opened). If not, go to " + data.uri + " and enter:");
        const c = Object.assign(document.createElement("p"), { className: "code", textContent: data.code });
        $("box").append(c);
        break;
      }
    }
  };
  return ch;
}

async function run(command, label) {
  busy = true; clearBox(); $("log").replaceChildren(); setStage(label); render();
  try {
    await invoke(command, { onEvent: channel() });
    setStage(command === "play" ? "Game closed." : "Done.");
  } catch (e) {
    say(String(e), "error");
    setStage("Stopped.");
  }
  busy = false; render();
}

async function signIn() {
  busy = true; clearBox(); render();
  try {
    who(await invoke("login", { onEvent: channel() }));
    clearBox();
  } catch (e) { say(String(e), "error"); }
  busy = false; render();
}

// Launcher self-update: check quietly at startup, install only when asked.
async function checkForUpdate() {
  try {
    const version = await invoke("check_update");
    if (!version) return;
    const btn = Object.assign(document.createElement("button"), { textContent: "Update and restart" });
    btn.onclick = async () => {
      btn.disabled = true; btn.textContent = "Installing…";
      try { await invoke("install_update"); } catch (e) { btn.disabled = false; btn.textContent = "Update and restart"; say(String(e), "error"); }
    };
    $("update").append(`RedLauncher ${version} is available.`, btn);
  } catch (e) { console.warn("update check failed:", e); } // offline or no release yet: not worth a message
}

$("play").onclick = () => run("play", "Starting…");
$("verify").onclick = () => run("verify_files", "Verifying…");

(async () => {
  try {
    const name = await invoke("status");
    who(name);
    if (!name) say("Sign in with your Microsoft account to play.");
  } catch (e) { who(null); say(String(e), "error"); }
})();
checkForUpdate();
