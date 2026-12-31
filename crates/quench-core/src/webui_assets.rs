//! Offline, zero-CDN HTML/CSS/JS assets for Quench's built-in WebUI.
//!
//! All user-supplied and model-supplied text is HTML-escaped before Markdown formatting
//! or inserted via `textContent` / DOM builders to prevent XSS on shared LAN networks.

pub(crate) fn pairing_page_html(allow_lan: bool) -> String {
    let mode_tag = if allow_lan { "LAN" } else { "LOCAL" };
    let html = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">
<title>Quench WebUI · Pair</title>
<style>
:root{--bg:#191918;--card:#232321;--line:#363632;--text:#ecebe4;--muted:#9d9b92;--accent:#d97757;--accent-hover:#e28668;--err:#ef8b8b;--ok:#7cc992;--input:#161614}
@media (prefers-color-scheme:light){:root{--bg:#f4f3ef;--card:#ffffff;--line:#dedcd4;--text:#1e1e1c;--muted:#68665f;--accent:#c86443;--accent-hover:#b85838;--err:#c93b3b;--ok:#257a45;--input:#f8f7f3}}
*{box-sizing:border-box}
body{margin:0;min-height:100vh;min-height:100dvh;background:var(--bg);color:var(--text);font:14px/1.5 system-ui,-apple-system,"Segoe UI",Roboto,"PingFang SC","Microsoft YaHei",sans-serif;display:flex;align-items:center;justify-content:center;padding:20px}
.card{width:min(390px,100%);background:var(--card);border:1px solid var(--line);border-radius:18px;padding:28px 24px;display:flex;flex-direction:column;gap:14px;box-shadow:0 16px 48px rgba(0,0,0,.22)}
.brand{display:flex;align-items:center;justify-content:space-between;gap:10px}
.brand-l{display:flex;align-items:center;gap:10px}
.dot{width:10px;height:10px;border-radius:50%;background:var(--accent);box-shadow:0 0 0 4px rgba(217,119,87,.18)}
h1{margin:0;font-size:19px;font-weight:650;letter-spacing:-.02em}
.badge{font-size:11px;font-weight:600;padding:2px 8px;border-radius:999px;border:1px solid var(--line);color:var(--muted)}
p{margin:0;color:var(--muted);font-size:13px}
label{display:flex;flex-direction:column;gap:6px;font-size:12px;color:var(--muted)}
input{width:100%;background:var(--input);color:var(--text);border:1px solid var(--line);border-radius:11px;padding:12px 14px;font-size:15px;outline:none;transition:border-color .15s}
input:focus{border-color:var(--accent)}
#code{font:600 22px/1.2 ui-monospace,SFMono-Regular,Consolas,monospace;text-align:center;letter-spacing:8px;padding-left:22px}
button{width:100%;background:var(--accent);color:#fff;border:none;border-radius:11px;padding:12px 16px;font-size:14px;font-weight:600;cursor:pointer;transition:background .15s,opacity .15s}
button:hover:not(:disabled){background:var(--accent-hover)}
button:disabled{opacity:.55;cursor:not-allowed}
.err{color:var(--err);font-size:13px;min-height:18px}
.lang-row{display:flex;justify-content:flex-end}
.link-btn{width:auto;background:transparent;color:var(--muted);border:1px solid var(--line);padding:4px 10px;font-size:12px;border-radius:8px}
.link-btn:hover:not(:disabled){background:var(--input);color:var(--text)}
</style>
</head>
<body>
<form class="card" id="pair-form">
  <div class="brand">
    <div class="brand-l"><span class="dot"></span><h1 id="t-title">Quench LAN Pairing</h1></div>
    <span class="badge" id="t-mode">__MODE__</span>
  </div>
  <p id="t-desc">Enter the 6-digit pairing code shown in Quench Desktop → Settings → Network.</p>
  <label><span id="t-code-lbl">Pairing code</span><input id="code" maxlength="6" placeholder="000000" inputmode="numeric" autocomplete="one-time-code" required></label>
  <label><span id="t-name-lbl">Device name</span><input id="name" maxlength="64" placeholder="Phone / Browser"></label>
  <button id="submit-btn" type="submit">Pair Device</button>
  <div id="err" class="err" role="alert"></div>
  <div class="lang-row"><button type="button" class="link-btn" id="lang-btn">EN</button></div>
</form>
<script>
const I18N = {
  "en": { title: "Quench LAN Pairing", desc: "Enter the 6-digit pairing code shown in Quench Desktop → Settings → Network.", code: "Pairing code", name: "Device name", namePh: "Phone / Browser", btn: "Pair Device", bad: "Enter a 6-digit code.", fail: "Pairing failed", lang: "EN" },
  "zh-CN": { title: "Quench 远程配对", desc: "输入 Quench 桌面端 → 设置 → 网络 中显示的 6 位配对码。", code: "配对码", name: "设备名称", namePh: "手机 / 浏览器", btn: "配对设备", bad: "请输入 6 位数字配对码。", fail: "配对失败", lang: "简" },
  "zh-TW": { title: "Quench 遠端配對", desc: "輸入 Quench 桌面端 → 設定 → 網路 中顯示的 6 位配對碼。", code: "配對碼", name: "裝置名稱", namePh: "手機 / 瀏覽器", btn: "配對裝置", bad: "請輸入 6 位數字配對碼。", fail: "配對失敗", lang: "繁" }
};
const LANGS = ["en", "zh-CN", "zh-TW"];
function detectLang() {
  const saved = localStorage.getItem("quench_webui_lang");
  if (saved && I18N[saved]) return saved;
  const nav = (navigator.language || "en").toLowerCase();
  if (nav.startsWith("zh-tw") || nav.startsWith("zh-hk") || nav.startsWith("zh-hant")) return "zh-TW";
  if (nav.startsWith("zh")) return "zh-CN";
  return "en";
}
let lang = detectLang();
function applyLang() {
  const t = I18N[lang];
  document.documentElement.lang = lang;
  document.getElementById("t-title").textContent = t.title;
  document.getElementById("t-desc").textContent = t.desc;
  document.getElementById("t-code-lbl").textContent = t.code;
  document.getElementById("t-name-lbl").textContent = t.name;
  document.getElementById("name").placeholder = t.namePh;
  document.getElementById("submit-btn").textContent = t.btn;
  document.getElementById("lang-btn").textContent = t.lang;
}
document.getElementById("lang-btn").onclick = () => {
  lang = LANGS[(LANGS.indexOf(lang) + 1) % LANGS.length];
  localStorage.setItem("quench_webui_lang", lang);
  applyLang();
};
applyLang();
const hashCode = new URLSearchParams(location.hash.slice(1)).get("code");
if (/^[0-9]{6}$/.test(hashCode || "")) {
  document.getElementById("code").value = hashCode;
  history.replaceState(null, "", location.pathname + location.search);
}
const defaultName = () => {
  const ua = navigator.userAgent || "";
  if (/iPhone/i.test(ua)) return "iPhone";
  if (/iPad/i.test(ua)) return "iPad";
  if (/Android/i.test(ua)) return "Android";
  if (/Macintosh/i.test(ua)) return "Mac Browser";
  if (/Windows/i.test(ua)) return "Windows Browser";
  return "Browser";
};
document.getElementById("name").value = localStorage.getItem("quench_device_name") || defaultName();
document.getElementById("pair-form").onsubmit = async (e) => {
  e.preventDefault();
  const err = document.getElementById("err");
  const btn = document.getElementById("submit-btn");
  const code = document.getElementById("code").value.replace(/\D/g, "").slice(0, 6);
  const name = document.getElementById("name").value.trim() || defaultName();
  err.textContent = "";
  if (code.length !== 6) { err.textContent = I18N[lang].bad; return; }
  localStorage.setItem("quench_device_name", name);
  btn.disabled = true;
  try {
    const res = await fetch("/api/pair", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ code, name })
    });
    const data = await res.json().catch(() => ({}));
    if (res.ok && data.ok) {
      location.href = "/";
    } else {
      err.textContent = data.error || I18N[lang].fail;
    }
  } catch (ex) {
    err.textContent = ex.message || I18N[lang].fail;
  } finally {
    btn.disabled = false;
  }
};
</script>
</body>
</html>"#;
    html.replace("__MODE__", mode_tag)
}

pub(crate) fn index_html() -> String {
    r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">
<title>Quench WebUI</title>
<style>
:root{
  --bg:#191918;--sidebar:#1f1f1d;--surface:#262624;--surface-2:#30302d;--line:#363632;
  --text:#ecebe4;--text-2:#c7c5bc;--muted:#96948b;--accent:#d97757;--accent-bg:rgba(217,119,87,.14);
  --ok:#6cc286;--warn:#e5b25d;--err:#ef8b8b;--code-bg:#141413;--add:#1e3526;--add-fg:#8be0a2;--del:#3a2022;--del-fg:#f49c9c;
  --shadow:0 12px 32px rgba(0,0,0,.32);
}
[data-theme="light"]{
  --bg:#f6f5f1;--sidebar:#ecebe5;--surface:#ffffff;--surface-2:#efeee9;--line:#dbd9d0;
  --text:#1c1c1a;--text-2:#3d3c37;--muted:#6d6b64;--accent:#c86443;--accent-bg:rgba(200,100,67,.12);
  --ok:#247a43;--warn:#a66f14;--err:#c43737;--code-bg:#f0efe9;--add:#e3f5e8;--add-fg:#1d6b38;--del:#fae6e6;--del-fg:#a82a2a;
  --shadow:0 12px 32px rgba(0,0,0,.1);
}
*{box-sizing:border-box}
html,body{height:100%;margin:0;background:var(--bg);color:var(--text);font:14px/1.55 system-ui,-apple-system,"Segoe UI",Roboto,"PingFang SC","Microsoft YaHei",sans-serif;-webkit-font-smoothing:antialiased}
button,select,input,textarea{font:inherit;color:inherit}
.app{display:grid;grid-template-columns:280px 1fr;height:100vh;height:100dvh;overflow:hidden}
.sidebar{background:var(--sidebar);border-right:1px solid var(--line);display:flex;flex-direction:column;min-height:0;z-index:20}
.sb-head{padding:12px 12px 10px;display:flex;align-items:center;justify-content:space-between;gap:8px;border-bottom:1px solid var(--line)}
.brand{display:flex;align-items:center;gap:8px;font-weight:700;font-size:15px}
.brand-dot{width:9px;height:9px;border-radius:50%;background:var(--accent)}
.sb-search{padding:10px 12px 6px}
.sb-search input{width:100%;background:var(--surface);border:1px solid var(--line);border-radius:9px;padding:7px 10px;font-size:13px;outline:none}
.sb-search input:focus{border-color:var(--accent)}
.sb-list{flex:1;overflow-y:auto;padding:4px 8px 12px;display:flex;flex-direction:column;gap:2px}
.sb-group{font-size:11px;font-weight:600;color:var(--muted);padding:10px 8px 4px;text-transform:none;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.sess{display:flex;flex-direction:column;gap:2px;width:100%;text-align:left;background:transparent;border:1px solid transparent;border-radius:10px;padding:8px 10px;cursor:pointer;transition:background .12s,border-color .12s}
.sess:hover{background:var(--surface)}
.sess.active{background:var(--surface);border-color:var(--line)}
.sess-row{display:flex;align-items:center;gap:6px;min-width:0}
.sess-title{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-size:13px;font-weight:500}
.sess-meta{font-size:11px;color:var(--muted);display:flex;align-items:center;justify-content:space-between;gap:6px}
.ind{width:7px;height:7px;border-radius:50%;flex:none}
.ind.run{background:var(--ok);animation:pulse 1.3s ease-in-out infinite}
.ind.appr{background:var(--warn);animation:pulse 1s ease-in-out infinite}
@keyframes pulse{0%,100%{opacity:1}50%{opacity:.35}}
.sb-foot{padding:10px 12px;border-top:1px solid var(--line);display:flex;flex-direction:column;gap:6px;font-size:12px;color:var(--muted)}
.sb-foot-row{display:flex;align-items:center;justify-content:space-between;gap:6px}
.chip{display:inline-flex;align-items:center;gap:5px;padding:2px 8px;border-radius:999px;font-size:11px;font-weight:600;border:1px solid var(--line);background:var(--surface);color:var(--text-2);white-space:nowrap}
.chip.lan{color:var(--ok);border-color:rgba(108,194,134,.4)}
.chip.local{color:var(--muted)}
.chip.busy{color:var(--accent);border-color:rgba(217,119,87,.45);background:var(--accent-bg)}
.chip.warn{color:var(--warn);border-color:rgba(229,178,93,.5)}
.chip.err{color:var(--err);border-color:rgba(239,139,139,.45)}
.main{display:flex;flex-direction:column;min-width:0;min-height:0;position:relative}
.topbar{height:52px;flex:none;padding:0 12px;border-bottom:1px solid var(--line);background:var(--surface);display:flex;align-items:center;gap:8px}
.tb-title{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-weight:600;font-size:14px}
.icon-btn{background:transparent;border:1px solid var(--line);border-radius:9px;padding:6px 9px;cursor:pointer;font-size:12px;color:var(--text-2);display:inline-flex;align-items:center;gap:5px;white-space:nowrap}
.icon-btn:hover:not(:disabled){background:var(--surface-2);color:var(--text)}
.icon-btn.primary{background:var(--accent);border-color:var(--accent);color:#fff;font-weight:600}
.icon-btn.primary:hover:not(:disabled){opacity:.9}
.icon-btn.danger{color:var(--err);border-color:rgba(239,139,139,.45)}
.icon-btn.danger:hover:not(:disabled){background:rgba(239,139,139,.12)}
.icon-btn:disabled{opacity:.45;cursor:not-allowed}
.menu-btn{display:none}
select.model-sel{max-width:190px;background:var(--surface-2);border:1px solid var(--line);border-radius:9px;padding:5px 8px;font-size:12px;outline:none}
.timeline-wrap{flex:1;min-height:0;position:relative;display:flex;flex-direction:column}
.timeline{flex:1;overflow-y:auto;padding:16px 18px 24px;display:flex;flex-direction:column;gap:12px}
.msg{max-width:min(820px,92%);padding:11px 14px;border-radius:14px;word-wrap:break-word;overflow-wrap:anywhere}
.msg.user{align-self:flex-end;background:var(--surface-2);border:1px solid var(--line);white-space:pre-wrap}
.msg.assistant{align-self:flex-start;background:var(--surface);border:1px solid var(--line);width:min(820px,96%)}
.msg.streaming{border-color:rgba(217,119,87,.5)}
.msg-role{font-size:11px;color:var(--muted);margin-bottom:4px;font-weight:600;display:flex;align-items:center;gap:6px}
.md p{margin:.4em 0}.md p:first-child{margin-top:0}.md p:last-child{margin-bottom:0}
.md h1,.md h2,.md h3,.md h4{margin:.7em 0 .35em;line-height:1.3}.md h1{font-size:18px}.md h2{font-size:16px}.md h3{font-size:15px}
.md ul,.md ol{margin:.35em 0;padding-left:22px}.md li{margin:.15em 0}
.md blockquote{margin:.4em 0;padding:4px 12px;border-left:3px solid var(--accent);color:var(--text-2);background:var(--surface-2);border-radius:0 8px 8px 0}
.md a{color:var(--accent);text-decoration:none;border-bottom:1px solid rgba(217,119,87,.35)}.md a:hover{border-bottom-color:var(--accent)}
.md code{font:12.5px/1.45 ui-monospace,SFMono-Regular,Consolas,monospace;background:var(--code-bg);padding:1px 5px;border-radius:5px;border:1px solid var(--line)}
.code-wrap{margin:.55em 0;background:var(--code-bg);border:1px solid var(--line);border-radius:10px;overflow:hidden}
.code-head{display:flex;justify-content:space-between;align-items:center;padding:5px 10px;background:var(--surface-2);border-bottom:1px solid var(--line);font-size:11px;color:var(--muted)}
.copy-btn{background:transparent;border:1px solid var(--line);border-radius:6px;padding:2px 8px;font-size:11px;cursor:pointer;color:var(--text-2)}
.copy-btn:hover{color:var(--text);background:var(--surface)}
.code-wrap pre{margin:0;padding:10px 12px;overflow-x:auto}
.code-wrap pre code{background:none;border:none;padding:0;font-size:12.5px}
details.tool-card{align-self:flex-start;max-width:min(820px,96%);background:var(--surface);border:1px solid var(--line);border-radius:10px;padding:6px 10px;font-size:12px;color:var(--text-2)}
details.tool-card summary{cursor:pointer;font-weight:500;display:flex;align-items:center;gap:6px;list-style:none}
details.tool-card summary::-webkit-details-marker{display:none}
details.tool-card pre{margin:6px 0 2px;padding:8px;background:var(--code-bg);border-radius:7px;overflow-x:auto;font:12px/1.4 ui-monospace,Consolas,monospace;white-space:pre-wrap;max-height:240px}
.approvals-tray{padding:0 16px 8px;display:flex;flex-direction:column;gap:8px;flex:none;max-height:38vh;overflow-y:auto}
.appr-card{background:var(--surface);border:1px solid rgba(229,178,93,.6);border-radius:12px;padding:12px 14px;display:flex;flex-direction:column;gap:8px;box-shadow:var(--shadow)}
.appr-head{display:flex;align-items:center;justify-content:space-between;gap:8px}
.appr-title{font-weight:650;font-size:13px;color:var(--warn)}
.appr-detail{font-size:12.5px;color:var(--text-2);white-space:pre-wrap;word-break:break-word;max-height:110px;overflow:auto}
.appr-diff{background:var(--code-bg);border:1px solid var(--line);border-radius:8px;padding:8px;font:12px/1.4 ui-monospace,Consolas,monospace;overflow:auto;max-height:180px}
.diff-line{white-space:pre;padding:0 4px}.diff-add{background:var(--add);color:var(--add-fg)}.diff-del{background:var(--del);color:var(--del-fg)}.diff-hunk{color:var(--muted)}
.appr-actions{display:flex;align-items:center;gap:8px;flex-wrap:wrap}
.jump-btn{position:absolute;right:18px;bottom:14px;background:var(--surface);border:1px solid var(--line);border-radius:999px;padding:6px 12px;font-size:12px;box-shadow:var(--shadow);cursor:pointer;display:none}
.jump-btn.show{display:inline-flex}
.composer{flex:none;border-top:1px solid var(--line);background:var(--surface);padding:10px 14px calc(10px + env(safe-area-inset-bottom));display:flex;flex-direction:column;gap:8px}
.attach-list{display:flex;flex-wrap:wrap;gap:6px}
.attach-chip{display:inline-flex;align-items:center;gap:6px;background:var(--surface-2);border:1px solid var(--line);border-radius:8px;padding:4px 8px;font-size:12px}
.attach-chip img{width:22px;height:22px;object-fit:cover;border-radius:4px}
.attach-chip button{background:none;border:none;color:var(--muted);cursor:pointer;padding:0 2px;font-size:14px}
.comp-row{display:flex;align-items:flex-end;gap:8px}
.comp-row textarea{flex:1;min-height:42px;max-height:180px;resize:none;background:var(--surface-2);border:1px solid var(--line);border-radius:12px;padding:10px 12px;font-size:14px;line-height:1.45;outline:none}
.comp-row textarea:focus{border-color:var(--accent)}
.send-btn{background:var(--accent);color:#fff;border:none;border-radius:11px;padding:10px 16px;font-weight:600;cursor:pointer;height:42px;white-space:nowrap}
.send-btn:disabled{opacity:.5;cursor:not-allowed}
.err-bar{color:var(--err);font-size:12px;padding:0 2px}
.empty{margin:auto;text-align:center;color:var(--muted);max-width:340px;padding:20px}
.empty h2{color:var(--text);font-size:17px;margin:0 0 6px}
.backdrop{display:none;position:fixed;inset:0;background:rgba(0,0,0,.45);z-index:15}
.modal-bg{display:none;position:fixed;inset:0;background:rgba(0,0,0,.5);z-index:40;align-items:center;justify-content:center;padding:16px}
.modal-bg.open{display:flex}
.modal{width:min(420px,100%);background:var(--surface);border:1px solid var(--line);border-radius:16px;padding:20px;display:flex;flex-direction:column;gap:12px;box-shadow:var(--shadow)}
.modal h3{margin:0;font-size:16px}
.modal label{display:flex;flex-direction:column;gap:5px;font-size:12px;color:var(--muted)}
.modal input,.modal select{background:var(--surface-2);border:1px solid var(--line);border-radius:9px;padding:9px 11px;font-size:14px;outline:none}
.modal-actions{display:flex;justify-content:flex-end;gap:8px;margin-top:4px}
@media (max-width:768px){
  .app{grid-template-columns:1fr}
  .sidebar{position:fixed;left:0;top:0;bottom:0;width:min(300px,84vw);transform:translateX(-100%);transition:transform .2s ease;box-shadow:var(--shadow)}
  .sidebar.open{transform:translateX(0)}
  .backdrop.open{display:block}
  .menu-btn{display:inline-flex}
  select.model-sel{max-width:128px}
  .timeline{padding:12px}
  .msg{max-width:96%}
}
</style>
</head>
<body>
<div class="app">
  <aside class="sidebar" id="sidebar">
    <div class="sb-head">
      <div class="brand"><span class="brand-dot"></span><span>Quench</span></div>
      <button class="icon-btn primary" id="new-sess-btn" type="button">+ New</button>
    </div>
    <div class="sb-search"><input id="sess-search" type="search" placeholder="Search sessions..."></div>
    <div class="sb-list" id="sess-list"></div>
    <div class="sb-foot">
      <div class="sb-foot-row"><span id="dev-name">Device</span><span class="chip" id="mode-chip">LOCAL</span></div>
      <div class="sb-foot-row"><span id="perm-chip" class="chip">Approve</span><button class="icon-btn" id="logout-btn" type="button">Sign out</button></div>
    </div>
  </aside>
  <div class="backdrop" id="backdrop"></div>
  <section class="main">
    <header class="topbar">
      <button class="icon-btn menu-btn" id="menu-btn" type="button" aria-label="Menu">☰</button>
      <div class="tb-title" id="active-title">Quench WebUI</div>
      <span class="chip" id="status-chip">Idle</span>
      <select class="model-sel" id="model-sel" title="Model"></select>
      <button class="icon-btn" id="theme-btn" type="button" title="Theme">◐</button>
      <button class="icon-btn" id="lang-btn" type="button">EN</button>
      <button class="icon-btn danger" id="stop-btn" type="button">Stop</button>
    </header>
    <div class="timeline-wrap">
      <main class="timeline" id="log"></main>
      <button class="jump-btn" id="jump-btn" type="button">↓</button>
    </div>
    <div class="approvals-tray" id="approvals-tray"></div>
    <form class="composer" id="composer">
      <div class="attach-list" id="attach-list"></div>
      <div class="err-bar" id="chat-error" role="alert"></div>
      <div class="comp-row">
        <input type="file" id="files" multiple hidden>
        <button class="icon-btn" id="attach-btn" type="button" title="Attach">📎</button>
        <textarea id="prompt" rows="1" placeholder="Message Quench... (Enter send, Shift+Enter newline)"></textarea>
        <button class="send-btn" id="send-btn" type="submit">Send</button>
      </div>
    </form>
  </section>
</div>
<div class="modal-bg" id="new-modal">
  <form class="modal" id="new-form">
    <h3 id="m-title">New Session</h3>
    <label><span id="m-ws-lbl">Workspace</span><select id="m-ws"></select></label>
    <label><span id="m-name-lbl">Title (optional)</span><input id="m-name" maxlength="120" placeholder="e.g. Fix login bug"></label>
    <div class="modal-actions">
      <button class="icon-btn" type="button" id="m-cancel">Cancel</button>
      <button class="icon-btn primary" type="submit" id="m-create">Create</button>
    </div>
  </form>
</div>
<script>
const I18N = {
  "en": {
    newBtn: "+ New", search: "Search sessions...", signOut: "Sign out", stop: "Stop", send: "Send",
    placeholder: "Message Quench... (Enter send, Shift+Enter newline)",
    idle: "Idle", thinking: "Thinking", tool: "Running tool", approval: "Approval needed", error: "Error",
    lan: "LAN", local: "LOCAL", canApprove: "Approve", readOnly: "Read only",
    emptyTitle: "Select or create a session", emptyDesc: "Messages stream live from Quench Desktop.",
    copy: "Copy", copied: "Copied", allow: "Allow once", deny: "Deny",
    noApprovePerm: "This device is read-only and cannot approve tool calls.",
    newTitle: "New Session", ws: "Workspace", titleOpt: "Title (optional)", titlePh: "e.g. Fix login bug",
    cancel: "Cancel", create: "Create", jump: "↓ Latest", you: "You", assistant: "Quench",
    attachErr: "Up to 5 files, at most 10 MiB each and 20 MiB total.", needSess: "Select a session first.",
    lang: "EN", streaming: "Streaming..."
  },
  "zh-CN": {
    newBtn: "+ 新建", search: "搜索会话...", signOut: "退出", stop: "停止", send: "发送",
    placeholder: "给 Quench 发消息...（Enter 发送，Shift+Enter 换行）",
    idle: "空闲", thinking: "思考中", tool: "执行工具", approval: "等待审批", error: "出错",
    lan: "局域网", local: "仅本机", canApprove: "可审批", readOnly: "只读",
    emptyTitle: "选择或新建一个会话", emptyDesc: "对话与工具状态将通过 SSE 实时同步。",
    copy: "复制", copied: "已复制", allow: "允许一次", deny: "拒绝",
    noApprovePerm: "当前设备为只读权限，无法执行审批操作。",
    newTitle: "新建会话", ws: "工作区", titleOpt: "标题（可选）", titlePh: "例如：修复登录问题",
    cancel: "取消", create: "创建", jump: "↓ 最新", you: "你", assistant: "Quench",
    attachErr: "最多 5 个文件，单个不超过 10 MiB，总计不超过 20 MiB。", needSess: "请先选择一个会话。",
    lang: "简", streaming: "输出中..."
  },
  "zh-TW": {
    newBtn: "+ 新增", search: "搜尋會話...", signOut: "登出", stop: "停止", send: "傳送",
    placeholder: "傳送訊息給 Quench...（Enter 傳送，Shift+Enter 換行）",
    idle: "閒置", thinking: "思考中", tool: "執行工具", approval: "等待核准", error: "錯誤",
    lan: "區域網路", local: "僅本機", canApprove: "可核准", readOnly: "唯讀",
    emptyTitle: "選擇或新增一個會話", emptyDesc: "對話與工具狀態將透過 SSE 即時同步。",
    copy: "複製", copied: "已複製", allow: "允許一次", deny: "拒絕",
    noApprovePerm: "目前裝置為唯讀權限，無法核准工具呼叫。",
    newTitle: "新增會話", ws: "工作區", titleOpt: "標題（選填）", titlePh: "例如：修復登入問題",
    cancel: "取消", create: "建立", jump: "↓ 最新", you: "你", assistant: "Quench",
    attachErr: "最多 5 個檔案，單檔不超過 10 MiB，總計不超過 20 MiB。", needSess: "請先選擇一個會話。",
    lang: "繁", streaming: "輸出中..."
  }
};
const LANGS = ["en", "zh-CN", "zh-TW"];
function detectLang() {
  const saved = localStorage.getItem("quench_webui_lang");
  if (saved && I18N[saved]) return saved;
  const nav = (navigator.language || "en").toLowerCase();
  if (nav.startsWith("zh-tw") || nav.startsWith("zh-hk") || nav.startsWith("zh-hant")) return "zh-TW";
  if (nav.startsWith("zh")) return "zh-CN";
  return "en";
}
let lang = detectLang();
const tr = (k) => I18N[lang][k] || I18N.en[k] || k;
let theme = localStorage.getItem("quench_webui_theme") || (matchMedia("(prefers-color-scheme:light)").matches ? "light" : "dark");
document.documentElement.dataset.theme = theme;

const state = {
  sessions: [],
  activeId: localStorage.getItem("quench_webui_session") || "",
  records: [],
  streamText: "",
  sessionState: "idle",
  approvals: [],
  models: [],
  workspaces: [],
  canApprove: true,
  allowLan: false,
  deviceName: "Device",
  selectedFiles: [],
  renderedRecordSig: ""
};

function applyI18n() {
  document.documentElement.lang = lang;
  document.getElementById("new-sess-btn").textContent = tr("newBtn");
  document.getElementById("sess-search").placeholder = tr("search");
  document.getElementById("logout-btn").textContent = tr("signOut");
  document.getElementById("stop-btn").textContent = tr("stop");
  document.getElementById("send-btn").textContent = tr("send");
  document.getElementById("prompt").placeholder = tr("placeholder");
  document.getElementById("jump-btn").textContent = tr("jump");
  document.getElementById("lang-btn").textContent = tr("lang");
  document.getElementById("m-title").textContent = tr("newTitle");
  document.getElementById("m-ws-lbl").textContent = tr("ws");
  document.getElementById("m-name-lbl").textContent = tr("titleOpt");
  document.getElementById("m-name").placeholder = tr("titlePh");
  document.getElementById("m-cancel").textContent = tr("cancel");
  document.getElementById("m-create").textContent = tr("create");
  renderStatusChip();
  renderDeviceFooter();
  renderApprovals();
  renderSessions();
}

function esc(s) {
  return String(s || "").replace(/[&<>"']/g, c => ({ "&":"&amp;","<":"&lt;",">":"&gt;","\"":"&quot;","'":"&#39;" }[c]));
}

function renderMarkdown(raw) {
  const src = String(raw || "");
  const blocks = [];
  const withPlaceholders = src.replace(/```([a-zA-Z0-9_+-]*)\n?([\s\S]*?)```/g, (_, codeLang, code) => {
    const idx = blocks.length;
    blocks.push({ lang: codeLang || "text", code });
    return `\u0000CODE_${idx}\u0000`;
  });
  let html = esc(withPlaceholders);
  html = html.replace(/`([^`\n]+)`/g, "<code>$1</code>");
  html = html.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
  html = html.replace(/\*([^*\n]+)\*/g, "<em>$1</em>");
  html = html.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, '<a href="$2" target="_blank" rel="noopener noreferrer">$1</a>');
  const lines = html.split("\n");
  const out = [];
  let inList = null;
  const closeList = () => { if (inList) { out.push(`</${inList}>`); inList = null; } };
  for (const line of lines) {
    const mCode = line.match(/^\u0000CODE_(\d+)\u0000$/);
    if (mCode) { closeList(); out.push(line); continue; }
    const h = line.match(/^(#{1,4})\s+(.*)$/);
    if (h) { closeList(); out.push(`<h${h[1].length}>${h[2]}</h${h[1].length}>`); continue; }
    const bq = line.match(/^&gt;\s?(.*)$/);
    if (bq) { closeList(); out.push(`<blockquote>${bq[1]}</blockquote>`); continue; }
    const ul = line.match(/^[-*]\s+(.*)$/);
    if (ul) { if (inList !== "ul") { closeList(); out.push("<ul>"); inList = "ul"; } out.push(`<li>${ul[1]}</li>`); continue; }
    const ol = line.match(/^\d+\.\s+(.*)$/);
    if (ol) { if (inList !== "ol") { closeList(); out.push("<ol>"); inList = "ol"; } out.push(`<li>${ol[1]}</li>`); continue; }
    closeList();
    if (!line.trim()) { out.push(""); continue; }
    out.push(`<p>${line}</p>`);
  }
  closeList();
  let joined = out.join("\n").replace(/\u0000CODE_(\d+)\u0000/g, (_, idx) => {
    const b = blocks[Number(idx)];
    const label = esc(b.lang);
    const body = esc(b.code.replace(/\n$/, ""));
    return `<div class="code-wrap"><div class="code-head"><span>${label}</span><button type="button" class="copy-btn" data-copy-code="${idx}">${esc(tr("copy"))}</button></div><pre><code>${body}</code></pre></div>`;
  });
  return { html: joined, blocks };
}

async function api(url, opts = {}) {
  const res = await fetch(url, opts);
  if (res.status === 401) { location.reload(); throw new Error("Unauthorized"); }
  const data = await res.json().catch(() => ({}));
  if (!res.ok && !data.error) data.error = `HTTP ${res.status}`;
  return { ok: res.ok, status: res.status, data };
}

function renderDeviceFooter() {
  document.getElementById("dev-name").textContent = state.deviceName;
  const mc = document.getElementById("mode-chip");
  mc.textContent = state.allowLan ? tr("lan") : tr("local");
  mc.className = "chip " + (state.allowLan ? "lan" : "local");
  const pc = document.getElementById("perm-chip");
  pc.textContent = state.canApprove ? tr("canApprove") : tr("readOnly");
  pc.className = "chip " + (state.canApprove ? "lan" : "warn");
}

function renderStatusChip() {
  const chip = document.getElementById("status-chip");
  const stopBtn = document.getElementById("stop-btn");
  const hasAppr = state.approvals.some(a => !state.activeId || a.session_id === state.activeId);
  const st = (state.sessionState || "idle").toLowerCase();
  let text = tr("idle"), cls = "chip";
  let busy = false;
  if (hasAppr) { text = tr("approval"); cls = "chip warn"; busy = true; }
  else if (st.includes("error") || st.includes("fail")) { text = tr("error"); cls = "chip err"; }
  else if (st.includes("tool") || st.includes("run")) { text = tr("tool"); cls = "chip busy"; busy = true; }
  else if (st !== "idle" && st !== "completed" && st !== "cancelled") { text = tr("thinking"); cls = "chip busy"; busy = true; }
  chip.textContent = text;
  chip.className = cls;
  stopBtn.disabled = !busy;
}

function wsName(p) {
  if (!p) return "General";
  const parts = String(p).replace(/[\\/]+$/, "").split(/[\\/]/);
  return parts[parts.length - 1] || p;
}

function renderSessions() {
  const q = document.getElementById("sess-search").value.trim().toLowerCase();
  const list = document.getElementById("sess-list");
  const filtered = state.sessions.filter(s =>
    !q || (s.title || "").toLowerCase().includes(q) || (s.workspace || "").toLowerCase().includes(q)
  );
  const groups = new Map();
  for (const s of filtered) {
    const key = wsName(s.workspace);
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(s);
  }
  const frag = document.createDocumentFragment();
  for (const [g, items] of groups) {
    const gh = document.createElement("div");
    gh.className = "sb-group";
    gh.textContent = g;
    frag.appendChild(gh);
    for (const s of items) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "sess" + (s.id === state.activeId ? " active" : "");
      const row = document.createElement("div");
      row.className = "sess-row";
      const pendingAppr = s.pending_approval || state.approvals.some(a => a.session_id === s.id);
      if (pendingAppr) {
        const d = document.createElement("span"); d.className = "ind appr"; row.appendChild(d);
      } else if (s.running) {
        const d = document.createElement("span"); d.className = "ind run"; row.appendChild(d);
      }
      const title = document.createElement("span");
      title.className = "sess-title";
      title.textContent = s.title || s.id;
      row.appendChild(title);
      const meta = document.createElement("div");
      meta.className = "sess-meta";
      const model = document.createElement("span");
      model.textContent = s.model || "";
      meta.appendChild(model);
      btn.appendChild(row);
      btn.appendChild(meta);
      btn.onclick = () => selectSession(s.id);
      frag.appendChild(btn);
    }
  }
  list.replaceChildren(frag);
  const active = state.sessions.find(s => s.id === state.activeId);
  document.getElementById("active-title").textContent = active ? (active.title || active.id) : "Quench WebUI";
}

function renderModels() {
  const sel = document.getElementById("model-sel");
  const active = state.sessions.find(s => s.id === state.activeId);
  const curModel = active ? active.model : "";
  const opts = state.models.length ? state.models : (curModel ? [{ model: curModel, label: curModel }] : []);
  sel.replaceChildren(...opts.map(m => {
    const o = document.createElement("option");
    o.value = m.model;
    o.textContent = m.label || m.model;
    if (m.model === curModel) o.selected = true;
    return o;
  }));
  sel.disabled = !opts.length;
}

function isNearBottom(el) {
  return el.scrollHeight - el.scrollTop - el.clientHeight < 120;
}

function bindCopyButtons(container, blocks) {
  container.querySelectorAll("[data-copy-code]").forEach(btn => {
    btn.onclick = async () => {
      const b = blocks[Number(btn.getAttribute("data-copy-code"))];
      if (!b) return;
      try {
        await navigator.clipboard.writeText(b.code.replace(/\n$/, ""));
        btn.textContent = tr("copied");
        setTimeout(() => { btn.textContent = tr("copy"); }, 1200);
      } catch (_) {}
    };
  });
}

function renderTimeline(forceScroll = false) {
  const log = document.getElementById("log");
  const stick = forceScroll || isNearBottom(log);
  const sig = state.activeId + "|" + state.records.length + "|" +
    (state.records.length ? (state.records[state.records.length - 1].content || "").length : 0);
  if (sig !== state.renderedRecordSig) {
    state.renderedRecordSig = sig;
    const frag = document.createDocumentFragment();
    if (!state.activeId || !state.records.length) {
      const empty = document.createElement("div");
      empty.className = "empty";
      const h2 = document.createElement("h2"); h2.textContent = tr("emptyTitle");
      const p = document.createElement("p"); p.textContent = tr("emptyDesc");
      empty.append(h2, p);
      frag.appendChild(empty);
    } else {
      for (const r of state.records) {
        if (r.kind === "user_message") {
          const d = document.createElement("div");
          d.className = "msg user";
          d.textContent = r.content || "";
          frag.appendChild(d);
        } else if (r.kind === "assistant_message" && (r.content || "").trim()) {
          const d = document.createElement("div");
          d.className = "msg assistant";
          const role = document.createElement("div");
          role.className = "msg-role";
          role.textContent = tr("assistant");
          const body = document.createElement("div");
          body.className = "md";
          const md = renderMarkdown(r.content || "");
          body.innerHTML = md.html;
          bindCopyButtons(body, md.blocks);
          d.append(role, body);
          frag.appendChild(d);
        } else if (r.kind === "tool_result") {
          const det = document.createElement("details");
          det.className = "tool-card";
          const sum = document.createElement("summary");
          sum.textContent = `⚙ ${r.name || r.tool_name || "tool"}`;
          const pre = document.createElement("pre");
          pre.textContent = String(r.content || r.output || "").slice(0, 2000);
          det.append(sum, pre);
          frag.appendChild(det);
        }
      }
    }
    const existingStream = document.getElementById("stream-bubble");
    log.replaceChildren(frag);
    if (existingStream && state.streamText) log.appendChild(existingStream);
  }
  let sb = document.getElementById("stream-bubble");
  if (state.streamText) {
    if (!sb) {
      sb = document.createElement("div");
      sb.id = "stream-bubble";
      sb.className = "msg assistant streaming";
      const role = document.createElement("div");
      role.className = "msg-role";
      role.textContent = `${tr("assistant")} · ${tr("streaming")}`;
      const body = document.createElement("div");
      body.className = "md";
      sb.append(role, body);
      log.appendChild(sb);
    }
    const body = sb.querySelector(".md");
    const md = renderMarkdown(state.streamText);
    body.innerHTML = md.html;
    bindCopyButtons(body, md.blocks);
  } else if (sb) {
    sb.remove();
  }
  if (stick) {
    log.scrollTop = log.scrollHeight;
    document.getElementById("jump-btn").classList.remove("show");
  } else {
    document.getElementById("jump-btn").classList.add("show");
  }
}

function renderApprovals() {
  const tray = document.getElementById("approvals-tray");
  const list = state.approvals.filter(a => !state.activeId || a.session_id === state.activeId);
  const frag = document.createDocumentFragment();
  for (const a of list) {
    const card = document.createElement("div");
    card.className = "appr-card";
    const head = document.createElement("div");
    head.className = "appr-head";
    const title = document.createElement("span");
    title.className = "appr-title";
    title.textContent = `⚠ ${a.title || a.kind || tr("approval")}`;
    head.appendChild(title);
    card.appendChild(head);
    if (a.detail) {
      const det = document.createElement("div");
      det.className = "appr-detail";
      det.textContent = a.detail;
      card.appendChild(det);
    }
    if (a.diff) {
      const diff = document.createElement("div");
      diff.className = "appr-diff";
      for (const ln of String(a.diff).split("\n").slice(0, 120)) {
        const el = document.createElement("div");
        el.className = "diff-line" + (ln.startsWith("+") && !ln.startsWith("+++") ? " diff-add" : ln.startsWith("-") && !ln.startsWith("---") ? " diff-del" : ln.startsWith("@@") ? " diff-hunk" : "");
        el.textContent = ln;
        diff.appendChild(el);
      }
      card.appendChild(diff);
    }
    const actions = document.createElement("div");
    actions.className = "appr-actions";
    const allow = document.createElement("button");
    allow.type = "button";
    allow.className = "icon-btn primary";
    allow.textContent = tr("allow");
    allow.disabled = !state.canApprove;
    allow.onclick = () => sendApprove(a.session_id, a.call_id, true);
    const deny = document.createElement("button");
    deny.type = "button";
    deny.className = "icon-btn danger";
    deny.textContent = tr("deny");
    deny.disabled = !state.canApprove;
    deny.onclick = () => sendApprove(a.session_id, a.call_id, false);
    actions.append(allow, deny);
    if (!state.canApprove) {
      const hint = document.createElement("span");
      hint.style.fontSize = "12px";
      hint.style.color = "var(--muted)";
      hint.textContent = tr("noApprovePerm");
      actions.appendChild(hint);
    }
    card.appendChild(actions);
    frag.appendChild(card);
  }
  tray.replaceChildren(frag);
  renderStatusChip();
}

async function sendApprove(sessionId, callId, allow) {
  const { ok, data } = await api("/api/approve", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ session_id: sessionId, call_id: callId, allow })
  });
  if (!ok) {
    document.getElementById("chat-error").textContent = data.error || "Failed";
    return;
  }
  state.approvals = state.approvals.filter(a => !(a.session_id === sessionId && a.call_id === callId));
  renderApprovals();
}

async function loadStatus() {
  const { ok, data } = await api("/api/status");
  if (!ok) return;
  state.allowLan = !!data.allow_lan;
  state.canApprove = data.can_approve !== false;
  state.deviceName = data.device_name || "Device";
  if (Array.isArray(data.pending_approvals)) state.approvals = data.pending_approvals;
  if (Array.isArray(data.models)) state.models = data.models;
  if (Array.isArray(data.workspaces)) state.workspaces = data.workspaces;
  renderDeviceFooter();
  renderModels();
  renderApprovals();
}

async function loadSessions() {
  const { ok, data } = await api("/api/sessions");
  if (!ok || !Array.isArray(data)) return;
  state.sessions = data;
  if (!state.activeId && data.length) {
    state.activeId = data[0].id;
    localStorage.setItem("quench_webui_session", state.activeId);
  } else if (state.activeId && !data.some(s => s.id === state.activeId)) {
    state.activeId = data.length ? data[0].id : "";
  }
  const active = data.find(s => s.id === state.activeId);
  if (active && active.state) state.sessionState = active.state;
  renderSessions();
  renderModels();
  renderStatusChip();
}

async function loadRecords(forceScroll = false) {
  if (!state.activeId) {
    state.records = [];
    renderTimeline(forceScroll);
    return;
  }
  const { ok, data } = await api("/api/sessions/" + encodeURIComponent(state.activeId));
  if (!ok || !Array.isArray(data)) return;
  state.records = data;
  renderTimeline(forceScroll);
}

function selectSession(id) {
  state.activeId = id;
  state.streamText = "";
  state.renderedRecordSig = "";
  localStorage.setItem("quench_webui_session", id);
  const s = state.sessions.find(x => x.id === id);
  state.sessionState = s && s.state ? s.state : "idle";
  closeSidebar();
  renderSessions();
  renderModels();
  renderApprovals();
  loadRecords(true);
}

function openSidebar() {
  document.getElementById("sidebar").classList.add("open");
  document.getElementById("backdrop").classList.add("open");
}
function closeSidebar() {
  document.getElementById("sidebar").classList.remove("open");
  document.getElementById("backdrop").classList.remove("open");
}

function renderAttachments() {
  const box = document.getElementById("attach-list");
  box.replaceChildren(...state.selectedFiles.map((file, idx) => {
    const chip = document.createElement("span");
    chip.className = "attach-chip";
    if (file.type && file.type.startsWith("image/")) {
      const im = document.createElement("img");
      im.src = URL.createObjectURL(file);
      chip.appendChild(im);
    }
    const nm = document.createElement("span");
    nm.textContent = file.name;
    const rm = document.createElement("button");
    rm.type = "button";
    rm.textContent = "×";
    rm.onclick = () => { state.selectedFiles.splice(idx, 1); renderAttachments(); };
    chip.append(nm, rm);
    return chip;
  }));
}

document.getElementById("menu-btn").onclick = openSidebar;
document.getElementById("backdrop").onclick = closeSidebar;
document.getElementById("sess-search").oninput = renderSessions;
document.getElementById("jump-btn").onclick = () => {
  const log = document.getElementById("log");
  log.scrollTop = log.scrollHeight;
  document.getElementById("jump-btn").classList.remove("show");
};
document.getElementById("log").onscroll = () => {
  if (isNearBottom(document.getElementById("log"))) {
    document.getElementById("jump-btn").classList.remove("show");
  }
};
document.getElementById("theme-btn").onclick = () => {
  theme = theme === "dark" ? "light" : "dark";
  document.documentElement.dataset.theme = theme;
  localStorage.setItem("quench_webui_theme", theme);
};
document.getElementById("lang-btn").onclick = () => {
  lang = LANGS[(LANGS.indexOf(lang) + 1) % LANGS.length];
  localStorage.setItem("quench_webui_lang", lang);
  applyI18n();
};
document.getElementById("logout-btn").onclick = async () => {
  await fetch("/api/logout", { method: "POST" }).catch(() => {});
  location.href = "/";
};
document.getElementById("stop-btn").onclick = async () => {
  if (!state.activeId) return;
  await api("/api/stop", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ session_id: state.activeId })
  });
};
document.getElementById("model-sel").onchange = async (e) => {
  const model = e.target.value;
  if (!model) return;
  await api("/api/model", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ session_id: state.activeId || null, model })
  });
};
document.getElementById("new-sess-btn").onclick = () => {
  const sel = document.getElementById("m-ws");
  const opts = state.workspaces.length ? state.workspaces : [];
  sel.replaceChildren(...opts.map(w => {
    const o = document.createElement("option");
    o.value = w.path;
    o.textContent = w.name ? `${w.name} (${w.path})` : w.path;
    return o;
  }));
  if (!opts.length) {
    const o = document.createElement("option");
    o.value = "";
    o.textContent = "Default workspace";
    sel.appendChild(o);
  }
  document.getElementById("m-name").value = "";
  document.getElementById("new-modal").classList.add("open");
};
document.getElementById("m-cancel").onclick = () => document.getElementById("new-modal").classList.remove("open");
document.getElementById("new-form").onsubmit = async (e) => {
  e.preventDefault();
  const workspace = document.getElementById("m-ws").value || null;
  const title = document.getElementById("m-name").value.trim() || null;
  const { ok, data } = await api("/api/sessions/new", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ workspace, title })
  });
  if (ok && data.id) {
    document.getElementById("new-modal").classList.remove("open");
    await loadSessions();
    selectSession(data.id);
  } else {
    document.getElementById("chat-error").textContent = data.error || "Failed";
  }
};
document.getElementById("attach-btn").onclick = () => document.getElementById("files").click();
document.getElementById("files").onchange = (e) => {
  const err = document.getElementById("chat-error");
  err.textContent = "";
  const incoming = Array.from(e.target.files || []);
  const next = state.selectedFiles.concat(incoming);
  if (next.length > 5 || next.some(f => f.size > 10 * 1024 * 1024) || next.reduce((s, f) => s + f.size, 0) > 20 * 1024 * 1024) {
    err.textContent = tr("attachErr");
  } else {
    state.selectedFiles = next;
    renderAttachments();
  }
  e.target.value = "";
};
const promptEl = document.getElementById("prompt");
promptEl.oninput = () => {
  promptEl.style.height = "auto";
  promptEl.style.height = Math.min(180, promptEl.scrollHeight) + "px";
};
promptEl.onkeydown = (e) => {
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    document.getElementById("composer").requestSubmit();
  }
};
document.getElementById("composer").onsubmit = async (e) => {
  e.preventDefault();
  const err = document.getElementById("chat-error");
  const sendBtn = document.getElementById("send-btn");
  const prompt = promptEl.value;
  err.textContent = "";
  if (!prompt.trim() && !state.selectedFiles.length) return;
  if (state.selectedFiles.length && !state.activeId) { err.textContent = tr("needSess"); return; }
  sendBtn.disabled = promptEl.disabled = true;
  try {
    const attachments = [];
    for (const file of state.selectedFiles) {
      const data_url = await new Promise((resolve, reject) => {
        const fr = new FileReader();
        fr.onload = () => resolve(fr.result);
        fr.onerror = () => reject(new Error("Could not read file."));
        fr.readAsDataURL(file);
      });
      const mime = data_url.slice(5, data_url.indexOf(";base64,")) || "application/octet-stream";
      attachments.push({ name: file.name, mime, data_url });
    }
    const { ok, data } = await api("/api/chat", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ session_id: state.activeId || null, prompt, attachments })
    });
    if (!ok || !data.ok) throw new Error(data.error || "Send failed");
    promptEl.value = "";
    promptEl.style.height = "auto";
    state.selectedFiles = [];
    renderAttachments();
    setTimeout(() => loadRecords(true), 250);
  } catch (ex) {
    err.textContent = ex.message || "Send failed";
  } finally {
    sendBtn.disabled = promptEl.disabled = false;
    promptEl.focus();
  }
};

function connectSse() {
  const es = new EventSource("/api/events");
  const parse = (ev) => { try { return JSON.parse(ev.data); } catch (_) { return {}; } };
  es.addEventListener("state", (ev) => {
    const d = parse(ev);
    const s = state.sessions.find(x => x.id === d.session_id);
    if (s) { s.state = d.state; s.running = d.state !== "idle" && d.state !== "completed" && d.state !== "cancelled"; }
    if (d.session_id === state.activeId) { state.sessionState = d.state; renderStatusChip(); }
    renderSessions();
  });
  es.addEventListener("delta", (ev) => {
    const d = parse(ev);
    if (d.session_id !== state.activeId) return;
    if (d.text) { state.streamText += d.text; renderTimeline(false); }
  });
  es.addEventListener("tool", (ev) => {
    const d = parse(ev);
    if (d.session_id === state.activeId) { state.sessionState = "tool"; renderStatusChip(); }
  });
  es.addEventListener("approval", (ev) => {
    const d = parse(ev);
    state.approvals = state.approvals.filter(a => !(a.session_id === d.session_id && a.call_id === d.call_id));
    state.approvals.push(d);
    renderApprovals();
    renderSessions();
  });
  es.addEventListener("approval_resolved", (ev) => {
    const d = parse(ev);
    state.approvals = state.approvals.filter(a => !(a.session_id === d.session_id && a.call_id === d.call_id));
    renderApprovals();
    renderSessions();
  });
  es.addEventListener("turn", (ev) => {
    const d = parse(ev);
    if (d.session_id === state.activeId) {
      state.streamText = "";
      state.sessionState = d.status === "failed" ? "error" : "idle";
      loadRecords(false);
    }
    loadSessions();
  });
  es.addEventListener("sessions", () => loadSessions());
  es.addEventListener("models", (ev) => {
    const d = parse(ev);
    if (Array.isArray(d.models)) { state.models = d.models; renderModels(); }
  });
}

applyI18n();
Promise.all([loadStatus(), loadSessions()]).then(() => loadRecords(true));
connectSse();
setInterval(loadSessions, 15000);
</script>
</body>
</html>"#
        .to_string()
}
