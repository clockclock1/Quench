//! Offline, zero-CDN HTML/CSS/JS assets for Quench's built-in WebUI.
//!
//! Styled to closely mirror the native GPUI desktop workbench (`Claude Code`, `Tempered Steel`,
//! and `Mist` styles in both Dark and Light modes): collapsible 256px sidebar with Pinned &
//! project-grouped sessions (5 shown by default) + full session management (rename, pin,
//! archive, export Markdown, delete), integrated 48px top bar with Compression/ACP inspector,
//! centered 760px borderless reading stream, 28px collapsible tool step cards, reasoning
//! disclosure rows, live todo checklist strip, approval diff tray with allow-once /
//! allow-for-session / deny-with-reason, slash commands, `@` file mentions, drag-drop &
//! clipboard image paste, and fixed password + 6-digit code login.
//!
//! All user-supplied and model-supplied text is HTML-escaped before Markdown formatting
//! or inserted via `textContent` / DOM builders to prevent XSS on shared LAN networks.

pub(crate) fn pairing_page_html(allow_lan: bool, password_enabled: bool) -> String {
    let mode_tag = if allow_lan { "LAN" } else { "LOCAL" };
    let pwd_flag = if password_enabled { "true" } else { "false" };
    let html = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">
<title>Quench WebUI · Pair</title>
<style>
:root{
  --canvas:#191A20;--sidebar:#1B1D24;--surface:#23252E;--hover:#2C2E3A;--border:#3B3E4B;
  --text:#F5F4F7;--text-2:#C3C3CF;--muted:#A3A4B4;--accent:#B7B8FF;--accent-hover:#CBCBFF;--accent-fg:#1F2045;
  --err:#FF6764;--ok:#40C977;--shadow:0 20px 56px rgba(0,0,0,.38)
}
@media (prefers-color-scheme:light){
  :root{
    --canvas:#F8F8FB;--sidebar:#F1F1F7;--surface:#FFFFFF;--hover:#EEEFFD;--border:#D8D8E3;
    --text:#22232E;--text-2:#494C60;--muted:#606477;--accent:#4F52AD;--accent-hover:#40428D;--accent-fg:#FFFFFF;
    --err:#C83A3A;--ok:#1E7E46;--shadow:0 18px 48px rgba(34,35,46,.12)
  }
}
*{box-sizing:border-box}
body{
  margin:0;min-height:100vh;min-height:100dvh;background:var(--canvas);color:var(--text);
  font:14px/1.5 system-ui,-apple-system,"Segoe UI",Roboto,"PingFang SC","Microsoft YaHei",sans-serif;
  display:flex;align-items:center;justify-content:center;padding:20px;-webkit-font-smoothing:antialiased
}
.card{
  width:min(410px,100%);background:var(--surface);border:1px solid var(--border);border-radius:18px;
  padding:28px 24px 22px;display:flex;flex-direction:column;gap:14px;box-shadow:var(--shadow)
}
.brand{display:flex;align-items:center;justify-content:space-between;gap:10px}
.brand-l{display:flex;align-items:center;gap:10px}
.logo{
  width:32px;height:32px;border-radius:9px;background:var(--accent);color:var(--accent-fg);
  display:flex;align-items:center;justify-content:center;flex:none
}
h1{margin:0;font-size:18px;font-weight:650;letter-spacing:-.02em}
.badge{
  font-size:11px;font-weight:600;padding:2px 9px;border-radius:999px;border:1px solid var(--border);
  color:var(--muted);background:var(--sidebar)
}
.badge.lan{color:var(--ok);border-color:color-mix(in srgb,var(--ok) 40%,transparent)}
.tabs{display:grid;grid-template-columns:1fr 1fr;gap:4px;background:var(--sidebar);padding:3px;border-radius:10px;border:1px solid var(--border)}
.tab{
  width:100%;background:transparent;color:var(--muted);border:none;border-radius:7px;
  padding:7px 10px;font-size:12.5px;font-weight:600;cursor:pointer
}
.tab.active{background:var(--surface);color:var(--text);box-shadow:0 1px 3px rgba(0,0,0,.18)}
p{margin:0;color:var(--muted);font-size:13px;line-height:1.5}
label{display:flex;flex-direction:column;gap:6px;font-size:12px;color:var(--text-2);font-weight:500}
.pw-wrap{position:relative;display:flex;align-items:center}
.pw-wrap input{padding-right:58px}
.pw-toggle{
  position:absolute;right:6px;width:auto;background:transparent;color:var(--muted);
  border:none;padding:5px 8px;font-size:12px;font-weight:500;border-radius:7px
}
.pw-toggle:hover:not(:disabled){background:var(--hover);color:var(--text)}
input{
  width:100%;background:var(--sidebar);color:var(--text);border:1px solid var(--border);border-radius:11px;
  padding:11px 14px;font-size:14.5px;outline:none;transition:border-color .15s,box-shadow .15s
}
input:focus{border-color:var(--accent);box-shadow:0 0 0 3px color-mix(in srgb,var(--accent) 22%,transparent)}
#code{font:600 22px/1.2 ui-monospace,SFMono-Regular,Consolas,monospace;text-align:center;letter-spacing:9px;padding-left:23px}
button.primary{
  width:100%;background:var(--accent);color:var(--accent-fg);border:none;border-radius:11px;
  padding:12px 16px;font-size:14px;font-weight:650;cursor:pointer;transition:background .15s,opacity .15s
}
button.primary:hover:not(:disabled){background:var(--accent-hover)}
button:disabled{opacity:.55;cursor:not-allowed}
.err{color:var(--err);font-size:12.5px;min-height:16px}
.foot{display:flex;justify-content:flex-end}
.link-btn{
  width:auto;background:transparent;color:var(--muted);border:1px solid var(--border);
  padding:4px 10px;font-size:12px;font-weight:500;border-radius:8px;cursor:pointer
}
.link-btn:hover:not(:disabled){background:var(--hover);color:var(--text)}
</style>
</head>
<body>
<form class="card" id="pair-form">
  <div class="brand">
    <div class="brand-l">
      <div class="logo" aria-hidden="true">
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="11" r="6.5"/><path d="M16.8 15.8 20.5 19.5"/></svg>
      </div>
      <h1 id="t-title">Quench LAN Pairing</h1>
    </div>
    <span class="badge" id="t-mode">__MODE__</span>
  </div>
  <div class="tabs" id="mode-tabs" hidden>
    <button type="button" class="tab active" id="tab-pw">Password</button>
    <button type="button" class="tab" id="tab-code">Pairing code</button>
  </div>
  <p id="t-desc">Enter the 6-digit pairing code shown in Quench Desktop → Settings → Network.</p>
  <label id="pw-field" hidden>
    <span id="t-pw-lbl">Password</span>
    <div class="pw-wrap">
      <input id="password" type="password" maxlength="256" autocomplete="current-password" placeholder="Enter fixed password">
      <button type="button" class="pw-toggle" id="pw-toggle">Show</button>
    </div>
  </label>
  <label id="code-field">
    <span id="t-code-lbl">Pairing code</span>
    <input id="code" maxlength="6" placeholder="000000" inputmode="numeric" autocomplete="one-time-code">
  </label>
  <label><span id="t-name-lbl">Device name</span><input id="name" maxlength="64" placeholder="Phone / Browser"></label>
  <button class="primary" id="submit-btn" type="submit">Pair Device</button>
  <div id="err" class="err" role="alert"></div>
  <div class="foot"><button type="button" class="link-btn" id="lang-btn">EN</button></div>
</form>
<script>
const PASSWORD_ENABLED = __PWD_ENABLED__;
const I18N = {
  "en": {
    title: "Quench LAN Pairing", tabPw: "Password", tabCode: "Pairing code",
    descPw: "Enter the fixed password configured in Quench Desktop → Settings → Network (letters, digits, symbols supported).",
    descCode: "Enter the 6-digit pairing code shown in Quench Desktop → Settings → Network.",
    pw: "Password", pwPh: "Enter fixed password", show: "Show", hide: "Hide",
    code: "Pairing code", name: "Device name", namePh: "Phone / Browser",
    btnPw: "Sign in", btnCode: "Pair Device",
    badCode: "Enter a 6-digit code.", badPw: "Enter your password.", fail: "Sign-in failed", lang: "EN"
  },
  "zh-CN": {
    title: "Quench 远程配对", tabPw: "固定密码", tabCode: "配对码",
    descPw: "输入在 Quench 桌面端 → 设置 → 网络 中设置的固定密码（支持字母、数字、符号）。",
    descCode: "输入 Quench 桌面端 → 设置 → 网络 中显示的 6 位配对码。",
    pw: "密码", pwPh: "输入固定密码", show: "显示", hide: "隐藏",
    code: "配对码", name: "设备名称", namePh: "手机 / 浏览器",
    btnPw: "登录", btnCode: "配对设备",
    badCode: "请输入 6 位数字配对码。", badPw: "请输入密码。", fail: "登录失败", lang: "简"
  },
  "zh-TW": {
    title: "Quench 遠端配對", tabPw: "固定密碼", tabCode: "配對碼",
    descPw: "輸入在 Quench 桌面端 → 設定 → 網路 中設定的固定密碼（支援字母、數字、符號）。",
    descCode: "輸入 Quench 桌面端 → 設定 → 網路 中顯示的 6 位配對碼。",
    pw: "密碼", pwPh: "輸入固定密碼", show: "顯示", hide: "隱藏",
    code: "配對碼", name: "裝置名稱", namePh: "手機 / 瀏覽器",
    btnPw: "登入", btnCode: "配對裝置",
    badCode: "請輸入 6 位數字配對碼。", badPw: "請輸入密碼。", fail: "登入失敗", lang: "繁"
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
let authMode = PASSWORD_ENABLED ? "password" : "code";

function applyMode() {
  const t = I18N[lang];
  const isPw = authMode === "password" && PASSWORD_ENABLED;
  document.getElementById("mode-tabs").hidden = !PASSWORD_ENABLED;
  document.getElementById("tab-pw").classList.toggle("active", isPw);
  document.getElementById("tab-code").classList.toggle("active", !isPw);
  document.getElementById("pw-field").hidden = !isPw;
  document.getElementById("code-field").hidden = isPw;
  document.getElementById("t-desc").textContent = isPw ? t.descPw : t.descCode;
  document.getElementById("submit-btn").textContent = isPw ? t.btnPw : t.btnCode;
  document.getElementById("err").textContent = "";
}
function applyLang() {
  const t = I18N[lang];
  document.documentElement.lang = lang;
  document.getElementById("t-title").textContent = t.title;
  document.getElementById("tab-pw").textContent = t.tabPw;
  document.getElementById("tab-code").textContent = t.tabCode;
  document.getElementById("t-pw-lbl").textContent = t.pw;
  document.getElementById("password").placeholder = t.pwPh;
  document.getElementById("t-code-lbl").textContent = t.code;
  document.getElementById("t-name-lbl").textContent = t.name;
  document.getElementById("name").placeholder = t.namePh;
  document.getElementById("lang-btn").textContent = t.lang;
  const pwInput = document.getElementById("password");
  document.getElementById("pw-toggle").textContent = pwInput.type === "password" ? t.show : t.hide;
  applyMode();
}
document.getElementById("tab-pw").onclick = () => { authMode = "password"; applyMode(); document.getElementById("password").focus(); };
document.getElementById("tab-code").onclick = () => { authMode = "code"; applyMode(); document.getElementById("code").focus(); };
document.getElementById("pw-toggle").onclick = () => {
  const pwInput = document.getElementById("password");
  pwInput.type = pwInput.type === "password" ? "text" : "password";
  document.getElementById("pw-toggle").textContent = pwInput.type === "password" ? I18N[lang].show : I18N[lang].hide;
};
document.getElementById("lang-btn").onclick = () => {
  lang = LANGS[(LANGS.indexOf(lang) + 1) % LANGS.length];
  localStorage.setItem("quench_webui_lang", lang);
  applyLang();
};
if (document.getElementById("t-mode").textContent === "LAN") {
  document.getElementById("t-mode").classList.add("lan");
}
const hashCode = new URLSearchParams(location.hash.slice(1)).get("code");
if (/^[0-9]{6}$/.test(hashCode || "")) {
  document.getElementById("code").value = hashCode;
  authMode = "code";
  history.replaceState(null, "", location.pathname + location.search);
}
applyLang();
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
  const name = document.getElementById("name").value.trim() || defaultName();
  const isPw = authMode === "password" && PASSWORD_ENABLED;
  err.textContent = "";
  let payload;
  if (isPw) {
    const password = document.getElementById("password").value;
    if (!password.length) { err.textContent = I18N[lang].badPw; return; }
    payload = { password, name };
  } else {
    const code = document.getElementById("code").value.replace(/\D/g, "").slice(0, 6);
    if (code.length !== 6) { err.textContent = I18N[lang].badCode; return; }
    payload = { code, name };
  }
  localStorage.setItem("quench_device_name", name);
  btn.disabled = true;
  try {
    const res = await fetch("/api/pair", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload)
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
        .replace("__PWD_ENABLED__", pwd_flag)
}

pub(crate) fn index_html() -> String {
    r#"<!doctype html>
<html lang="en" data-style="claude" data-theme="dark">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">
<title>Quench WebUI</title>
<style>
/* Exact design tokens mirroring crates/quench-ui/src/theme.rs */
:root,
[data-style="claude"][data-theme="dark"]{
  --canvas:#191A20;--sidebar:#1B1D24;--surface:#23252E;--surface-deep:#121824;--user-bubble:#30324A;
  --hover:#2B2D39;--active:#323544;--border:#3B3E4B;--border-subtle:rgba(255,255,255,.08);
  --text:#F5F4F7;--text-2:#C3C3CF;--muted:#A3A4B4;
  --accent:#B7B8FF;--accent-hover:#CBCBFF;--accent-fg:#1F2045;--accent-tint:rgba(183,184,255,.14);
  --ok:#40C977;--warn:#FF8549;--running:#A8BFFF;--err:#FF6764;
  --add:rgba(64,201,119,.16);--add-fg:#7DE2A4;--del:rgba(255,103,100,.16);--del-fg:#FF9C99;
  --shadow:0 12px 34px rgba(0,0,0,.38);--capsule-shadow:0 8px 28px rgba(0,0,0,.32);
  --sidebar-w:256px;--col-max:760px;--radius-card:12px;--radius-item:8px;--radius-capsule:18px;
}
[data-style="claude"][data-theme="light"]{
  --canvas:#F8F8FB;--sidebar:#F1F1F7;--surface:#FFFFFF;--surface-deep:#F1F4FA;--user-bubble:#EEEFFD;
  --hover:#EAEAF4;--active:#E2E3F2;--border:#D8D8E3;--border-subtle:rgba(34,35,46,.08);
  --text:#22232E;--text-2:#494C60;--muted:#606477;
  --accent:#4F52AD;--accent-hover:#40428D;--accent-fg:#FFFFFF;--accent-tint:rgba(79,82,173,.11);
  --ok:#1E7E46;--warn:#C86B1A;--running:#3856A8;--err:#C83A3A;
  --add:rgba(30,126,70,.12);--add-fg:#176638;--del:rgba(200,58,58,.11);--del-fg:#A82A2A;
  --shadow:0 12px 32px rgba(34,35,46,.12);--capsule-shadow:0 6px 24px rgba(34,35,46,.08);
}
[data-style="steel"][data-theme="dark"]{
  --canvas:#15181D;--sidebar:#111419;--surface:#1C2027;--surface-deep:#0E1013;--user-bubble:#232933;
  --hover:#212730;--active:#28303B;--border:#2A303A;--border-subtle:rgba(255,255,255,.07);
  --text:#EEF1F4;--text-2:#B9C1CB;--muted:#8B95A3;
  --accent:#FF8A3D;--accent-hover:#FFA25E;--accent-fg:#1D1307;--accent-tint:rgba(255,138,61,.15);
  --ok:#58C987;--warn:#FFC24D;--running:#93BDD1;--err:#FF6F66;
  --add:rgba(88,201,135,.16);--add-fg:#86DEB0;--del:rgba(255,111,102,.16);--del-fg:#FF9E96;
  --shadow:0 14px 36px rgba(0,0,0,.45);--capsule-shadow:0 8px 26px rgba(0,0,0,.38);
}
[data-style="steel"][data-theme="light"]{
  --canvas:#F4F5F7;--sidebar:#EBEEF2;--surface:#FFFFFF;--surface-deep:#EFF1F4;--user-bubble:#E4ECF2;
  --hover:#E3E7EC;--active:#D9DFE7;--border:#DCE0E6;--border-subtle:rgba(28,32,38,.08);
  --text:#1C2026;--text-2:#49525E;--muted:#5E6775;
  --accent:#B34608;--accent-hover:#993B06;--accent-fg:#FFFFFF;--accent-tint:rgba(179,70,8,.11);
  --ok:#1E7E46;--warn:#96660A;--running:#2E6E8E;--err:#C23B3B;
  --add:rgba(30,126,70,.12);--add-fg:#176638;--del:rgba(194,59,59,.11);--del-fg:#A22929;
  --shadow:0 12px 30px rgba(28,32,38,.11);--capsule-shadow:0 6px 22px rgba(28,32,38,.07);
}
[data-style="mist"][data-theme="dark"]{
  --canvas:#16171C;--sidebar:#111216;--surface:#1F2028;--surface-deep:#101116;--user-bubble:#2A2D3C;
  --hover:#252732;--active:#2D3040;--border:#323544;--border-subtle:rgba(255,255,255,.06);
  --text:#F1F2F6;--text-2:#C0C3D0;--muted:#8E92A4;
  --accent:#9FA8FF;--accent-hover:#BAC1FF;--accent-fg:#151833;--accent-tint:rgba(159,168,255,.14);
  --ok:#49C882;--warn:#F4B254;--running:#9BB7F8;--err:#F47474;
  --add:rgba(73,200,130,.16);--add-fg:#86E2B0;--del:rgba(244,116,116,.16);--del-fg:#FFA3A3;
  --shadow:0 16px 42px rgba(0,0,0,.42);--capsule-shadow:0 10px 30px rgba(0,0,0,.35);
}
[data-style="mist"][data-theme="light"]{
  --canvas:#FBFBFD;--sidebar:#F3F4F8;--surface:#FFFFFF;--surface-deep:#F3F4F8;--user-bubble:#ECEFFA;
  --hover:#ECEEF5;--active:#E3E6F2;--border:#E2E4EC;--border-subtle:rgba(30,32,44,.06);
  --text:#1D1E28;--text-2:#4B4E62;--muted:#6D7186;
  --accent:#4B56C9;--accent-hover:#3E48B3;--accent-fg:#FFFFFF;--accent-tint:rgba(75,86,201,.10);
  --ok:#1E8149;--warn:#B86E14;--running:#3559B5;--err:#C93C3C;
  --add:rgba(30,129,73,.11);--add-fg:#176639;--del:rgba(201,60,60,.10);--del-fg:#A82A2A;
  --shadow:0 12px 36px rgba(30,32,44,.08);--capsule-shadow:0 8px 28px rgba(30,32,44,.07);
}

*{box-sizing:border-box}
html,body{
  height:100%;margin:0;background:var(--canvas);color:var(--text);
  font:14px/1.6 system-ui,-apple-system,"Segoe UI",Roboto,"PingFang SC","Hiragino Sans GB","Microsoft YaHei",sans-serif;
  -webkit-font-smoothing:antialiased;overflow:hidden
}
button,select,input,textarea{font:inherit;color:inherit}
svg.ico{width:15px;height:15px;flex:none;stroke:currentColor;fill:none;stroke-width:1.85;stroke-linecap:round;stroke-linejoin:round}
svg.ico.sm{width:13px;height:13px}

/* Shell */
.app{display:flex;height:100vh;height:100dvh;overflow:hidden;position:relative}
.app.drag-over::after{
  content:"";position:fixed;inset:10px;border:2px dashed var(--accent);border-radius:16px;
  background:var(--accent-tint);pointer-events:none;z-index:80
}
.sidebar{
  width:var(--sidebar-w);flex:none;background:var(--sidebar);border-right:1px solid var(--border-subtle);
  display:flex;flex-direction:column;min-height:0;z-index:25;transition:margin-left .2s cubic-bezier(.22,1,.36,1),transform .22s cubic-bezier(.22,1,.36,1)
}
.app.sb-collapsed .sidebar{margin-left:calc(-1 * var(--sidebar-w))}
[data-style="steel"] .sidebar{border-right-color:var(--border)}

.sb-head{height:48px;flex:none;padding:0 10px 0 12px;display:flex;align-items:center;justify-content:space-between;gap:8px}
.brand{display:flex;align-items:center;gap:8px;font-weight:650;font-size:14.5px;letter-spacing:-.015em}
.brand-mark{
  width:22px;height:22px;border-radius:6px;background:var(--accent);color:var(--accent-fg);
  display:flex;align-items:center;justify-content:center;flex:none
}
.sb-new-wrap{padding:4px 10px 8px;display:flex;gap:6px}
.new-btn{
  flex:1;height:32px;display:inline-flex;align-items:center;justify-content:center;gap:6px;
  background:var(--surface);border:1px solid var(--border-subtle);border-radius:var(--radius-item);
  font-size:12.5px;font-weight:550;cursor:pointer;color:var(--text);transition:background .12s,border-color .12s
}
.new-btn:hover{background:var(--hover);border-color:var(--border)}
.sb-search{padding:0 10px 8px;position:relative}
.sb-search svg.ico{position:absolute;left:19px;top:8px;color:var(--muted);pointer-events:none;width:13px;height:13px}
.sb-search input{
  width:100%;height:30px;background:transparent;border:1px solid var(--border-subtle);border-radius:var(--radius-item);
  padding:0 10px 0 28px;font-size:12.5px;color:var(--text);outline:none;transition:border-color .14s,background .14s
}
.sb-search input::placeholder{color:var(--muted)}
.sb-search input:focus{background:var(--surface);border-color:var(--border)}

.sb-list{flex:1;overflow-y:auto;padding:2px 8px 12px;display:flex;flex-direction:column;gap:2px}
.sb-section{margin-top:6px}.sb-section:first-child{margin-top:0}
.sb-group-btn{
  width:100%;display:flex;align-items:center;gap:6px;padding:5px 8px;background:transparent;border:none;
  border-radius:6px;color:var(--muted);font-size:11.5px;font-weight:600;cursor:pointer;text-align:left
}
.sb-group-btn:hover{color:var(--text-2);background:var(--hover)}
.sb-group-name{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.sb-group-cnt{font-size:10.5px;font-weight:500;opacity:.72}
.sb-group-items{display:flex;flex-direction:column;gap:1px;padding-left:2px}
.sess-wrap{position:relative;display:flex;align-items:center}
.sess{
  display:flex;align-items:center;gap:7px;width:100%;text-align:left;background:transparent;border:1px solid transparent;
  border-radius:var(--radius-item);padding:6px 30px 6px 9px;cursor:pointer;color:var(--text-2);transition:background .1s,color .1s
}
.sess:hover,.sess-wrap:hover .sess{background:var(--hover);color:var(--text)}
.sess.active{background:var(--active);color:var(--text);font-weight:550}
.sess.archived{opacity:.62}
[data-style="steel"] .sess.active{border-color:var(--border)}
.sess-main{flex:1;min-width:0;display:flex;flex-direction:column;gap:1px}
.sess-title{overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-size:12.5px;line-height:1.35}
.sess-sub{font-size:10.5px;color:var(--muted);overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.sess-more{
  position:absolute;right:4px;top:50%;transform:translateY(-50%);width:22px;height:22px;border-radius:5px;
  border:none;background:transparent;color:var(--muted);display:flex;align-items:center;justify-content:center;
  cursor:pointer;opacity:0;transition:opacity .12s,background .12s
}
.sess-wrap:hover .sess-more,.sess-wrap:focus-within .sess-more,.sess.active + .sess-more{opacity:1}
.sess-more:hover{background:var(--surface);color:var(--text)}
.ind{width:6px;height:6px;border-radius:50%;flex:none}
.ind.run{background:var(--running);animation:pulse 1.3s ease-in-out infinite}
.ind.appr{background:var(--warn);animation:pulse 1s ease-in-out infinite}
@keyframes pulse{0%,100%{opacity:1}50%{opacity:.32}}
.more-btn{
  width:100%;background:transparent;border:none;border-radius:6px;padding:4px 9px;text-align:left;
  font-size:11.5px;color:var(--muted);cursor:pointer
}
.more-btn:hover{color:var(--text-2);background:var(--hover)}

.sb-foot{padding:8px 10px 10px;border-top:1px solid var(--border-subtle);display:flex;flex-direction:column;gap:6px;font-size:11.5px;color:var(--muted)}
.sb-foot-row{display:flex;align-items:center;justify-content:space-between;gap:6px}
.dev-lbl{min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;color:var(--text-2);font-weight:500}
.style-pills{display:flex;gap:2px;background:var(--canvas);padding:2px;border-radius:8px;border:1px solid var(--border-subtle)}
.style-pill{
  border:none;background:transparent;color:var(--muted);font-size:10.5px;font-weight:550;
  padding:3px 7px;border-radius:6px;cursor:pointer;white-space:nowrap
}
.style-pill.active{background:var(--surface);color:var(--text);box-shadow:0 1px 2px rgba(0,0,0,.15)}

/* Main Column */
.main{flex:1;display:flex;flex-direction:column;min-width:0;min-height:0;background:var(--canvas);position:relative}
.topbar{
  height:48px;flex:none;padding:0 14px;display:flex;align-items:center;gap:8px;
  border-bottom:1px solid var(--border-subtle);background:var(--canvas)
}
.tb-left{display:flex;align-items:center;gap:8px;flex:1;min-width:0}
.tb-title-btn{
  background:transparent;border:none;padding:3px 6px;border-radius:6px;cursor:pointer;
  font-size:13.5px;font-weight:600;color:var(--text);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;min-width:0;text-align:left
}
.tb-title-btn:hover{background:var(--hover)}
.tb-ws{
  font-size:11px;color:var(--muted);background:var(--surface);border:1px solid var(--border-subtle);
  padding:2px 8px;border-radius:999px;white-space:nowrap;max-width:140px;overflow:hidden;text-overflow:ellipsis
}
.tb-right{display:flex;align-items:center;gap:5px;flex:none}
.chip{
  display:inline-flex;align-items:center;gap:5px;padding:2px 8px;border-radius:999px;
  font-size:11px;font-weight:600;border:1px solid var(--border-subtle);background:var(--surface);color:var(--text-2);white-space:nowrap
}
button.chip{cursor:pointer}
button.chip:hover{border-color:var(--border);color:var(--text)}
.chip.ok{color:var(--ok);border-color:color-mix(in srgb,var(--ok) 35%,transparent)}
.chip.busy{color:var(--accent);border-color:color-mix(in srgb,var(--accent) 40%,transparent);background:var(--accent-tint)}
.chip.warn{color:var(--warn);border-color:color-mix(in srgb,var(--warn) 42%,transparent)}
.chip.err{color:var(--err);border-color:color-mix(in srgb,var(--err) 40%,transparent)}

.icon-btn{
  height:28px;min-width:28px;padding:0 8px;background:transparent;border:1px solid transparent;border-radius:7px;
  cursor:pointer;font-size:12px;color:var(--text-2);display:inline-flex;align-items:center;justify-content:center;gap:5px;
  white-space:nowrap;transition:background .12s,color .12s,border-color .12s
}
.icon-btn:hover:not(:disabled){background:var(--hover);color:var(--text)}
.icon-btn.bordered{border-color:var(--border-subtle);background:var(--surface)}
.icon-btn.bordered:hover:not(:disabled){border-color:var(--border)}
.icon-btn.primary{background:var(--accent);border-color:var(--accent);color:var(--accent-fg);font-weight:600}
.icon-btn.primary:hover:not(:disabled){background:var(--accent-hover)}
.icon-btn.danger{color:var(--err);border-color:color-mix(in srgb,var(--err) 40%,transparent)}
.icon-btn.danger:hover:not(:disabled){background:color-mix(in srgb,var(--err) 14%,transparent)}
.icon-btn:disabled{opacity:.45;cursor:not-allowed}
.icon-btn.active{background:var(--accent-tint);color:var(--accent)}

/* Timeline */
.timeline-wrap{flex:1;min-height:0;position:relative;display:flex;flex-direction:column}
.timeline{flex:1;overflow-y:auto;padding:20px 18px 28px}
.stream{max-width:var(--col-max);margin:0 auto;width:100%;display:flex;flex-direction:column;gap:14px}

.welcome{margin:auto;padding:48px 16px 24px;max-width:520px;width:100%;display:flex;flex-direction:column;align-items:center;text-align:center;gap:14px}
.welcome-logo{
  width:46px;height:46px;border-radius:13px;background:var(--accent-tint);color:var(--accent);
  border:1px solid color-mix(in srgb,var(--accent) 28%,transparent);display:flex;align-items:center;justify-content:center
}
.welcome h2{margin:0;font-size:22px;font-weight:650;letter-spacing:-.025em}
.welcome p{margin:0;font-size:13.5px;color:var(--muted)}
.starters{display:flex;flex-wrap:wrap;justify-content:center;gap:8px;margin-top:6px}
.starter{
  background:var(--surface);border:1px solid var(--border-subtle);border-radius:999px;
  padding:7px 14px;font-size:12.5px;color:var(--text-2);cursor:pointer
}
.starter:hover{background:var(--hover);border-color:var(--border);color:var(--text)}

.user-row{display:flex;flex-direction:column;align-items:flex-end;gap:3px;width:100%}
.user-bubble{
  max-width:min(620px,86%);background:var(--user-bubble);color:var(--text);
  border-radius:16px;padding:10px 14px;font-size:14px;line-height:1.55;
  white-space:pre-wrap;word-wrap:break-word;overflow-wrap:anywhere
}
[data-style="steel"] .user-bubble{border:1px solid var(--border)}
.user-bubble.supplement{border:1px dashed var(--border);font-size:13px;opacity:.92}
.user-imgs{display:flex;flex-wrap:wrap;gap:6px;margin-bottom:8px}
.user-imgs img{max-width:220px;max-height:160px;border-radius:10px;border:1px solid var(--border-subtle);display:block;object-fit:cover}
.msg-actions{display:flex;align-items:center;gap:6px;font-size:11px;color:var(--muted);opacity:0;transition:opacity .12s}
.user-row:hover .msg-actions,.asst-block:hover .msg-actions,.msg-actions.always{opacity:.85}
.msg-actions button{
  background:transparent;border:none;color:var(--muted);cursor:pointer;padding:2px 6px;border-radius:5px;font-size:11px
}
.msg-actions button:hover{background:var(--hover);color:var(--text)}

.asst-block{width:100%;display:flex;flex-direction:column;gap:4px;word-wrap:break-word;overflow-wrap:anywhere}
.stream-cursor{display:inline-block;width:7px;height:14px;background:var(--accent);vertical-align:-2px;margin-left:3px;border-radius:2px;animation:pulse .9s ease-in-out infinite}

.md{font-size:14px;line-height:1.65;color:var(--text)}
.md p{margin:.45em 0}.md p:first-child{margin-top:0}.md p:last-child{margin-bottom:0}
.md h1,.md h2,.md h3,.md h4{margin:.9em 0 .4em;line-height:1.3;font-weight:650;letter-spacing:-.015em}
.md h1{font-size:19px}.md h2{font-size:16.5px}.md h3{font-size:15px}
.md ul,.md ol{margin:.4em 0;padding-left:22px}.md li{margin:.18em 0}
.md blockquote{
  margin:.55em 0;padding:6px 12px;border-left:3px solid var(--accent);
  color:var(--text-2);background:var(--surface);border-radius:0 8px 8px 0
}
.md a{color:var(--accent);text-decoration:none;border-bottom:1px solid color-mix(in srgb,var(--accent) 40%,transparent)}
.md a:hover{border-bottom-color:var(--accent)}
.md code{
  font:12.5px/1.45 ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;
  background:var(--surface-deep);padding:1.5px 5px;border-radius:5px;border:1px solid var(--border-subtle)
}
.code-wrap{margin:.6em 0;background:var(--surface-deep);border:1px solid var(--border-subtle);border-radius:10px;overflow:hidden}
.code-head{
  display:flex;justify-content:space-between;align-items:center;padding:5px 10px;
  background:var(--surface);border-bottom:1px solid var(--border-subtle);font-size:11px;color:var(--muted)
}
.copy-btn{background:transparent;border:1px solid var(--border-subtle);border-radius:6px;padding:2px 8px;font-size:11px;cursor:pointer;color:var(--text-2)}
.copy-btn:hover{color:var(--text);background:var(--hover)}
.code-wrap pre{margin:0;padding:11px 13px;overflow-x:auto}
.code-wrap pre code{background:none;border:none;padding:0;font-size:12.5px;line-height:1.5}
.md table{width:100%;border-collapse:collapse;margin:.6em 0;font-size:13px;display:block;overflow-x:auto}
.md th,.md td{border:1px solid var(--border-subtle);padding:6px 10px;text-align:left}
.md th{background:var(--surface);font-weight:600}
.md hr{border:none;border-top:1px solid var(--border-subtle);margin:14px 0}

details.reasoning{width:100%}
details.reasoning summary{
  list-style:none;cursor:pointer;display:inline-flex;align-items:center;gap:6px;
  padding:3px 6px;margin-left:-6px;border-radius:6px;font-size:12px;color:var(--muted);user-select:none
}
details.reasoning summary::-webkit-details-marker{display:none}
details.reasoning summary:hover{color:var(--text-2);background:var(--hover)}
details.reasoning .r-body{
  margin:4px 0 2px;padding:8px 12px;border-left:2px solid var(--border);
  font-size:12.5px;line-height:1.55;color:var(--text-2);white-space:pre-wrap;max-height:260px;overflow-y:auto
}

details.tool-step{width:100%;background:var(--surface);border:1px solid var(--border-subtle);border-radius:var(--radius-item);overflow:hidden}
details.tool-step summary{
  list-style:none;cursor:pointer;min-height:30px;padding:4px 10px;display:flex;align-items:center;gap:8px;
  font-size:12px;color:var(--text-2);user-select:none
}
details.tool-step summary::-webkit-details-marker{display:none}
details.tool-step summary:hover{background:var(--hover)}
.t-name{font-weight:600;color:var(--text);font-family:ui-monospace,SFMono-Regular,Consolas,monospace;font-size:11.5px;flex:none}
.t-arg{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;color:var(--muted);font-family:ui-monospace,SFMono-Regular,Consolas,monospace;font-size:11.5px}
.t-body{border-top:1px solid var(--border-subtle);padding:8px 10px;background:var(--surface-deep);display:flex;flex-direction:column;gap:6px}
.t-lbl{font-size:10.5px;color:var(--muted);font-weight:600;text-transform:uppercase;letter-spacing:.03em}
.t-body pre{margin:0;overflow-x:auto;font:11.5px/1.45 ui-monospace,SFMono-Regular,Consolas,monospace;white-space:pre-wrap;max-height:240px;color:var(--text-2)}

.divider-card{
  display:flex;align-items:center;gap:8px;padding:5px 12px;border-radius:999px;
  background:var(--surface);border:1px solid var(--border-subtle);font-size:11.5px;color:var(--muted);align-self:center
}
.err-card{
  padding:10px 13px;border-radius:var(--radius-card);border:1px solid color-mix(in srgb,var(--err) 35%,transparent);
  background:color-mix(in srgb,var(--err) 8%,transparent);color:var(--err);font-size:12.5px;white-space:pre-wrap;word-break:break-word
}
.jump-btn{
  position:absolute;left:50%;transform:translateX(-50%);bottom:12px;
  background:var(--surface);border:1px solid var(--border);border-radius:999px;
  padding:5px 13px;font-size:12px;color:var(--text);box-shadow:var(--shadow);cursor:pointer;display:none;align-items:center;gap:5px
}
.jump-btn.show{display:inline-flex}

/* Composer Lane */
.bottom-lane{
  flex:none;width:100%;padding:0 16px calc(12px + env(safe-area-inset-bottom));
  display:flex;flex-direction:column;align-items:center;gap:8px;background:var(--canvas)
}
.bottom-col{width:100%;max-width:var(--col-max);display:flex;flex-direction:column;gap:8px;position:relative}

.ac-popup{
  background:var(--surface);border:1px solid var(--border);border-radius:12px;padding:4px;
  box-shadow:var(--shadow);max-height:210px;overflow-y:auto;display:flex;flex-direction:column;gap:1px
}
.ac-item{
  display:flex;align-items:center;justify-content:space-between;gap:10px;width:100%;
  background:transparent;border:none;border-radius:7px;padding:7px 10px;text-align:left;cursor:pointer;font-size:12.5px
}
.ac-item:hover,.ac-item.active{background:var(--hover)}
.ac-item .ac-k{font-weight:600;color:var(--text);font-family:ui-monospace,SFMono-Regular,Consolas,monospace;font-size:12px}
.ac-item .ac-d{color:var(--muted);font-size:11.5px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}

details.todo-strip{background:var(--surface);border:1px solid var(--border-subtle);border-radius:10px;padding:6px 10px;font-size:12px}
details.todo-strip summary{list-style:none;cursor:pointer;display:flex;align-items:center;justify-content:space-between;gap:8px;color:var(--text-2);font-weight:550}
details.todo-strip summary::-webkit-details-marker{display:none}
.todo-items{margin-top:6px;display:flex;flex-direction:column;gap:4px;max-height:150px;overflow-y:auto}
.todo-row{display:flex;align-items:center;gap:7px;font-size:12px;color:var(--text-2)}
.todo-row.done{color:var(--muted);text-decoration:line-through}
.todo-dot{width:11px;height:11px;border-radius:50%;border:1.5px solid var(--muted);flex:none}
.todo-dot.in_progress{border-color:var(--running);background:color-mix(in srgb,var(--running) 30%,transparent)}
.todo-dot.completed{border-color:var(--ok);background:var(--ok)}

.approvals-tray{display:flex;flex-direction:column;gap:8px;max-height:36vh;overflow-y:auto}
.appr-card{
  background:var(--surface);border:1px solid color-mix(in srgb,var(--warn) 55%,transparent);
  border-radius:var(--radius-card);padding:12px 14px;display:flex;flex-direction:column;gap:8px;box-shadow:var(--shadow)
}
.appr-title{font-weight:650;font-size:13px;color:var(--warn)}
.appr-detail{font-size:12px;color:var(--text-2);white-space:pre-wrap;word-break:break-word;max-height:100px;overflow:auto}
.appr-diff{
  background:var(--surface-deep);border:1px solid var(--border-subtle);border-radius:8px;
  padding:8px;font:11.5px/1.45 ui-monospace,SFMono-Regular,Consolas,monospace;overflow:auto;max-height:180px
}
.diff-line{white-space:pre;padding:0 4px}.diff-add{background:var(--add);color:var(--add-fg)}.diff-del{background:var(--del);color:var(--del-fg)}.diff-hunk{color:var(--muted)}
.appr-reason{
  width:100%;background:var(--sidebar);border:1px solid var(--border-subtle);border-radius:8px;
  padding:6px 10px;font-size:12px;outline:none
}
.appr-reason:focus{border-color:var(--accent)}
.appr-actions{display:flex;align-items:center;gap:6px;flex-wrap:wrap}

.capsule{
  background:var(--surface);border:1px solid var(--border);border-radius:var(--radius-capsule);
  padding:10px 12px 8px;display:flex;flex-direction:column;gap:6px;box-shadow:var(--capsule-shadow);
  transition:border-color .15s
}
.capsule:focus-within{border-color:color-mix(in srgb,var(--accent) 60%,var(--border))}
.attach-list{display:flex;flex-wrap:wrap;gap:6px}
.attach-chip{
  display:inline-flex;align-items:center;gap:6px;background:var(--canvas);border:1px solid var(--border-subtle);
  border-radius:8px;padding:3px 8px;font-size:11.5px;color:var(--text-2)
}
.attach-chip img{width:20px;height:20px;object-fit:cover;border-radius:4px}
.attach-chip button{background:none;border:none;color:var(--muted);cursor:pointer;padding:0 2px;font-size:13px;line-height:1}
.capsule textarea{
  width:100%;min-height:28px;max-height:190px;resize:none;background:transparent;border:none;
  padding:2px 2px 4px;font-size:14px;line-height:1.5;color:var(--text);outline:none
}
.capsule textarea::placeholder{color:var(--muted)}
.cap-bar{display:flex;align-items:center;justify-content:space-between;gap:6px;flex-wrap:wrap}
.cap-left{display:flex;align-items:center;gap:3px;min-width:0;flex:1;flex-wrap:wrap}
.cap-right{display:flex;align-items:center;gap:6px;flex:none}
select.pill-sel{
  height:26px;max-width:170px;background:transparent;border:1px solid transparent;border-radius:7px;
  padding:0 5px;font-size:11.5px;color:var(--text-2);outline:none;cursor:pointer
}
select.pill-sel:hover:not(:disabled){background:var(--hover);color:var(--text)}
select.pill-sel:disabled{opacity:.5;cursor:not-allowed}
select.pill-sel option{background:var(--surface);color:var(--text)}
.send-circle{
  width:30px;height:30px;border-radius:999px;border:none;background:var(--accent);color:var(--accent-fg);
  display:inline-flex;align-items:center;justify-content:center;cursor:pointer;transition:background .14s,opacity .14s
}
.send-circle:hover:not(:disabled){background:var(--accent-hover)}
.send-circle:disabled{opacity:.42;cursor:not-allowed}
.send-circle.stop{border-radius:8px;background:var(--text);color:var(--canvas)}
.err-bar{color:var(--err);font-size:12px;padding:0 4px}.err-bar:empty{display:none}
.cap-hint{font-size:11px;color:var(--muted);text-align:center;opacity:.72}

/* Context Popover Menu & Modals */
.ctx-menu{
  position:fixed;z-index:60;background:var(--surface);border:1px solid var(--border);border-radius:10px;
  padding:4px;min-width:155px;box-shadow:var(--shadow);display:none;flex-direction:column;gap:1px
}
.ctx-menu.open{display:flex}
.ctx-menu button{
  width:100%;background:transparent;border:none;border-radius:6px;padding:6px 10px;text-align:left;
  font-size:12.5px;color:var(--text-2);cursor:pointer
}
.ctx-menu button:hover:not(:disabled){background:var(--hover);color:var(--text)}
.ctx-menu button.danger{color:var(--err)}
.ctx-menu button:disabled{opacity:.45;cursor:not-allowed}

.toast{
  position:fixed;bottom:22px;right:22px;z-index:90;background:var(--surface);border:1px solid var(--border);
  border-radius:10px;padding:9px 14px;font-size:12.5px;box-shadow:var(--shadow);display:none
}
.toast.show{display:block}

.backdrop{display:none;position:fixed;inset:0;background:rgba(0,0,0,.45);z-index:20}
.modal-bg{display:none;position:fixed;inset:0;background:rgba(0,0,0,.5);z-index:50;align-items:center;justify-content:center;padding:16px}
.modal-bg.open{display:flex}
.modal{
  width:min(480px,100%);max-height:86vh;overflow-y:auto;background:var(--surface);border:1px solid var(--border);
  border-radius:16px;padding:20px;display:flex;flex-direction:column;gap:12px;box-shadow:var(--shadow)
}
.modal h3{margin:0;font-size:16px;display:flex;align-items:center;justify-content:space-between;gap:8px}
.modal label{display:flex;flex-direction:column;gap:5px;font-size:12px;color:var(--muted);font-weight:500}
.modal input,.modal select{
  background:var(--sidebar);border:1px solid var(--border);border-radius:9px;padding:9px 11px;font-size:13.5px;outline:none;color:var(--text)
}
.modal input:focus,.modal select:focus{border-color:var(--accent)}
.modal-actions{display:flex;justify-content:flex-end;gap:8px;margin-top:4px}

.acp-bar{height:6px;border-radius:999px;background:var(--sidebar);overflow:hidden}
.acp-fill{height:100%;background:var(--accent);border-radius:999px}
.acp-stats{display:grid;grid-template-columns:1fr 1fr;gap:8px;font-size:12px}
.acp-stat{background:var(--sidebar);border:1px solid var(--border-subtle);border-radius:9px;padding:8px 10px}
.acp-stat .k{color:var(--muted);font-size:11px}
.acp-stat .v{color:var(--text);font-weight:650;font-size:13px}
details.acp-blk{background:var(--sidebar);border:1px solid var(--border-subtle);border-radius:9px;padding:7px 10px;font-size:12px}
details.acp-blk summary{cursor:pointer;display:flex;justify-content:space-between;gap:8px;list-style:none}
details.acp-blk summary::-webkit-details-marker{display:none}
details.acp-blk pre{margin:6px 0 0;white-space:pre-wrap;font-size:11.5px;color:var(--text-2);max-height:180px;overflow-y:auto}

@media (max-width:768px){
  .sidebar{position:fixed;left:0;top:0;bottom:0;width:min(290px,84vw);margin-left:0 !important;transform:translateX(-100%);box-shadow:var(--shadow)}
  .app.sb-mobile-open .sidebar{transform:translateX(0)}
  .app.sb-mobile-open .backdrop{display:block}
  .tb-ws{display:none}
  .sess-more{opacity:.78}
  .msg-actions{opacity:.78}
  .timeline{padding:14px 12px 20px}
  .bottom-lane{padding:0 10px calc(10px + env(safe-area-inset-bottom))}
  select.pill-sel{max-width:118px}
  .cap-hint{display:none}
}
</style>
</head>
<body>
<div class="app" id="app">
  <aside class="sidebar" id="sidebar">
    <div class="sb-head">
      <div class="brand">
        <div class="brand-mark" aria-hidden="true">
          <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="11" r="6.5"/><path d="M16.8 15.8 20.5 19.5"/></svg>
        </div>
        <span>Quench</span>
      </div>
      <button class="icon-btn" id="sb-hide-btn" type="button" title="Toggle sidebar">
        <svg class="ico" viewBox="0 0 24 24"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16"/></svg>
      </button>
    </div>
    <div class="sb-new-wrap">
      <button class="new-btn" id="new-sess-btn" type="button">
        <svg class="ico sm" viewBox="0 0 24 24"><path d="M12 5v14M5 12h14"/></svg>
        <span id="new-sess-lbl">New chat</span>
      </button>
    </div>
    <div class="sb-search">
      <svg class="ico" viewBox="0 0 24 24"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>
      <input id="sess-search" type="search" placeholder="Search sessions...">
    </div>
    <div class="sb-list" id="sess-list"></div>
    <div class="sb-foot">
      <div class="sb-foot-row">
        <span class="dev-lbl" id="dev-name">Device</span>
        <span class="chip" id="mode-chip">LOCAL</span>
      </div>
      <div class="sb-foot-row">
        <button class="icon-btn bordered" id="toggle-arch-btn" type="button" style="height:24px;font-size:11px">Archived</button>
        <button class="icon-btn bordered" id="logout-btn" type="button" style="height:24px;font-size:11px">Sign out</button>
      </div>
      <div class="sb-foot-row">
        <div class="style-pills" id="style-pills">
          <button type="button" class="style-pill" data-style-opt="claude" id="st-claude">Claude</button>
          <button type="button" class="style-pill" data-style-opt="steel" id="st-steel">Steel</button>
          <button type="button" class="style-pill" data-style-opt="mist" id="st-mist">Mist</button>
        </div>
        <span class="chip" id="perm-chip">Approve</span>
      </div>
    </div>
  </aside>
  <div class="backdrop" id="backdrop"></div>

  <section class="main">
    <header class="topbar">
      <div class="tb-left">
        <button class="icon-btn" id="menu-btn" type="button" title="Toggle sidebar">
          <svg class="ico" viewBox="0 0 24 24"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16"/></svg>
        </button>
        <button type="button" class="tb-title-btn" id="active-title" title="Click to rename">Quench</button>
        <span class="tb-ws" id="active-ws" hidden></span>
      </div>
      <div class="tb-right">
        <span class="chip" id="status-chip">Idle</span>
        <button type="button" class="chip" id="usage-chip" title="Compression / ACP" hidden></button>
        <button class="icon-btn" id="export-btn" type="button" title="Export Markdown">
          <svg class="ico" viewBox="0 0 24 24"><path d="M12 3v12m0 0-4-4m4 4 4-4M4 19h16"/></svg>
        </button>
        <button class="icon-btn" id="theme-btn" type="button" title="Light / Dark">
          <svg class="ico" id="theme-ico" viewBox="0 0 24 24"><circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/></svg>
        </button>
        <button class="icon-btn bordered" id="lang-btn" type="button">EN</button>
      </div>
    </header>

    <div class="timeline-wrap">
      <main class="timeline" id="log">
        <div class="stream" id="stream"></div>
      </main>
      <button class="jump-btn" id="jump-btn" type="button">↓ Latest</button>
    </div>

    <div class="bottom-lane">
      <div class="bottom-col">
        <div id="ac-slot"></div>
        <div class="approvals-tray" id="approvals-tray"></div>
        <div id="todo-slot"></div>
        <div class="err-bar" id="chat-error" role="alert"></div>
        <form class="capsule" id="composer">
          <div class="attach-list" id="attach-list"></div>
          <textarea id="prompt" rows="1" placeholder="Describe a task..."></textarea>
          <div class="cap-bar">
            <div class="cap-left">
              <input type="file" id="files" multiple hidden>
              <button class="icon-btn" id="attach-btn" type="button" title="Attach">
                <svg class="ico" viewBox="0 0 24 24"><path d="m21.44 11.05-9.19 9.19a6 6 0 0 1-8.49-8.49l8.57-8.57A4 4 0 1 1 18 8.84l-8.59 8.57a2 2 0 0 1-2.83-2.83l8.49-8.48"/></svg>
              </button>
              <select class="pill-sel" id="agent-mode-sel" title="Mode">
                <option value="agent">Agent</option>
                <option value="plan">Plan</option>
                <option value="goal">Goal</option>
              </select>
              <select class="pill-sel" id="perm-mode-sel" title="Permission">
                <option value="ask">Ask</option>
                <option value="accept_edits">Edits</option>
                <option value="auto">Auto</option>
              </select>
              <select class="pill-sel" id="think-sel" title="Thinking">
                <option value="off">Think: Off</option>
                <option value="low">Low</option>
                <option value="medium">Medium</option>
                <option value="high">High</option>
              </select>
              <select class="pill-sel" id="model-sel" title="Model"></select>
            </div>
            <div class="cap-right">
              <button class="send-circle" id="send-btn" type="submit" title="Send" aria-label="Send">
                <svg class="ico sm" viewBox="0 0 24 24"><path d="m12 19V5M5 12l7-7 7 7"/></svg>
              </button>
              <button class="send-circle stop" id="stop-btn" type="button" title="Stop" aria-label="Stop" hidden>
                <svg class="ico sm" viewBox="0 0 24 24"><rect x="6" y="6" width="12" height="12" rx="1.5" fill="currentColor" stroke="none"/></svg>
              </button>
            </div>
          </div>
        </form>
        <div class="cap-hint" id="cap-hint">Enter to send · Shift+Enter for newline · / commands · @ files</div>
      </div>
    </div>
  </section>
</div>

<div class="ctx-menu" id="sess-menu">
  <button type="button" id="cm-rename">Rename</button>
  <button type="button" id="cm-pin">Pin</button>
  <button type="button" id="cm-archive">Archive</button>
  <button type="button" id="cm-export">Export Markdown</button>
  <button type="button" id="cm-delete" class="danger">Delete</button>
</div>

<div class="modal-bg" id="new-modal">
  <form class="modal" id="new-form">
    <h3 id="m-title">New Session</h3>
    <label><span id="m-ws-lbl">Workspace</span><select id="m-ws"></select></label>
    <label><span id="m-name-lbl">Title (optional)</span><input id="m-name" maxlength="120" placeholder="e.g. Fix login bug"></label>
    <div class="modal-actions">
      <button class="icon-btn bordered" type="button" id="m-cancel">Cancel</button>
      <button class="icon-btn primary" type="submit" id="m-create">Create</button>
    </div>
  </form>
</div>

<div class="modal-bg" id="acp-modal">
  <div class="modal">
    <h3>
      <span id="acp-title">Compression / ACP</span>
      <button class="icon-btn" type="button" id="acp-close">×</button>
    </h3>
    <div id="acp-body">Loading…</div>
    <div class="modal-actions">
      <button class="icon-btn bordered" type="button" id="acp-refresh">Refresh</button>
      <button class="icon-btn primary" type="button" id="acp-compact">Compact now</button>
    </div>
  </div>
</div>

<div class="toast" id="toast"></div>

<script>
const I18N = {
  "en": {
    newBtn: "New chat", search: "Search sessions...", signOut: "Sign out", archived: "Archived",
    placeholder: "Describe a task… (/ commands, @ files)", hint: "Enter to send · Shift+Enter for newline · / commands · @ files",
    idle: "Idle", thinking: "Thinking", tool: "Running tool", approval: "Approval", error: "Error",
    lan: "LAN", local: "LOCAL", canApprove: "Approve", readOnly: "Read only",
    pinned: "Pinned", showMore: "Show more", showLess: "Show less",
    welcomeTitle: "What can Quench help you build?",
    welcomeDesc: "Live synced with Quench Desktop over SSE.",
    starters: ["Explain this codebase", "Run tests & fix failures", "Review uncommitted diff"],
    copy: "Copy", copied: "Copied", rerun: "Rerun", allow: "Allow once", allowSess: "Allow session", deny: "Deny",
    reasonPh: "Optional rejection reason…",
    noApprovePerm: "Read-only device — cannot approve tool calls.",
    newTitle: "New Session", ws: "Workspace", titleOpt: "Title (optional)", titlePh: "e.g. Fix login bug",
    cancel: "Cancel", create: "Create", jump: "↓ Latest",
    reasoning: "Thinking", compacted: "Context compacted", cancelled: "Turn cancelled",
    todoTitle: "Tasks", args: "Arguments", output: "Output",
    rename: "Rename", pin: "Pin", unpin: "Unpin", archive: "Archive", unarchive: "Unarchive",
    exportMd: "Export Markdown", del: "Delete", delConfirm: "Delete this session permanently?",
    renamePrompt: "New session title:",
    acpTitle: "Compression / ACP", refresh: "Refresh", compactNow: "Compact now",
    acpActive: "Active blocks", acpFolded: "Cumulative folded", acpCcr: "CCR store / retrieve",
    acpRanges: "Compressible ranges", acpEmpty: "No compressed blocks yet.",
    modeAgent: "Agent", modePlan: "Plan", modeGoal: "Goal",
    permAsk: "Ask", permEdits: "Allow edits", permAuto: "Auto",
    thinkOff: "Think: Off", thinkLow: "Think: Low", thinkMed: "Think: Med", thinkHigh: "Think: High",
    attachErr: "Up to 5 files, at most 10 MiB each and 20 MiB total.", needSess: "Select a session first.",
    lang: "EN", stClaude: "Claude", stSteel: "Steel", stMist: "Mist", defaultWs: "Default workspace",
    compactSent: "Compaction requested.", saved: "Updated.", deleted: "Session deleted.",
    slashNew: "Start a new session", slashCompact: "Compact conversation context",
    slashAcp: "Open ACP compression inspector", slashExport: "Export current session as Markdown",
    slashStop: "Stop current turn"
  },
  "zh-CN": {
    newBtn: "新建对话", search: "搜索会话...", signOut: "退出", archived: "已归档",
    placeholder: "描述任务…（/ 命令，@ 引用文件）", hint: "Enter 发送 · Shift+Enter 换行 · / 命令 · @ 引用文件",
    idle: "空闲", thinking: "思考中", tool: "执行工具", approval: "待审批", error: "出错",
    lan: "局域网", local: "仅本机", canApprove: "可审批", readOnly: "只读",
    pinned: "置顶", showMore: "展开更多", showLess: "收起",
    welcomeTitle: "今天想让 Quench 帮你做什么？",
    welcomeDesc: "已通过 SSE 与 Quench 桌面端实时同步。",
    starters: ["解释这个项目结构", "运行测试并修复失败", "检查未提交的代码差异"],
    copy: "复制", copied: "已复制", rerun: "重跑此轮", allow: "允许一次", allowSess: "本会话允许", deny: "拒绝",
    reasonPh: "可选：填写拒绝原因…",
    noApprovePerm: "当前设备为只读权限，无法审批工具调用。",
    newTitle: "新建会话", ws: "工作区", titleOpt: "标题（可选）", titlePh: "例如：修复登录问题",
    cancel: "取消", create: "创建", jump: "↓ 回到最新",
    reasoning: "思考过程", compacted: "已压缩上下文", cancelled: "本轮已取消",
    todoTitle: "任务清单", args: "参数", output: "输出",
    rename: "重命名", pin: "置顶", unpin: "取消置顶", archive: "归档", unarchive: "取消归档",
    exportMd: "导出 Markdown", del: "删除", delConfirm: "确定永久删除这个会话吗？",
    renamePrompt: "请输入新会话标题：",
    acpTitle: "压缩 / ACP 状态", refresh: "刷新", compactNow: "立即压缩",
    acpActive: "活跃块数", acpFolded: "累计折叠", acpCcr: "CCR 卸载 / 取回",
    acpRanges: "可压缩范围", acpEmpty: "暂无压缩块。",
    modeAgent: "智能体", modePlan: "规划", modeGoal: "目标",
    permAsk: "询问", permEdits: "允许编辑", permAuto: "全自动",
    thinkOff: "思考：关", thinkLow: "思考：低", thinkMed: "思考：中", thinkHigh: "思考：高",
    attachErr: "最多 5 个文件，单个不超过 10 MiB，总计不超过 20 MiB。", needSess: "请先选择一个会话。",
    lang: "简", stClaude: "Claude", stSteel: "淬钢", stMist: "雾白", defaultWs: "默认工作区",
    compactSent: "已发起上下文压缩。", saved: "已更新。", deleted: "会话已删除。",
    slashNew: "新建会话", slashCompact: "压缩当前上下文",
    slashAcp: "打开 ACP 压缩面板", slashExport: "导出为 Markdown",
    slashStop: "停止当前运行"
  },
  "zh-TW": {
    newBtn: "新增對話", search: "搜尋會話...", signOut: "登出", archived: "已封存",
    placeholder: "描述任務…（/ 指令，@ 引用檔案）", hint: "Enter 傳送 · Shift+Enter 換行 · / 指令 · @ 引用檔案",
    idle: "閒置", thinking: "思考中", tool: "執行工具", approval: "待核准", error: "錯誤",
    lan: "區域網路", local: "僅本機", canApprove: "可核准", readOnly: "唯讀",
    pinned: "置頂", showMore: "展開更多", showLess: "收合",
    welcomeTitle: "今天想讓 Quench 幫你做什麼？",
    welcomeDesc: "已透過 SSE 與 Quench 桌面端即時同步。",
    starters: ["解釋這個專案結構", "執行測試並修復失敗", "檢查未提交的程式碼差異"],
    copy: "複製", copied: "已複製", rerun: "重跑此輪", allow: "允許一次", allowSess: "此會話允許", deny: "拒絕",
    reasonPh: "選填：拒絕原因…",
    noApprovePerm: "目前裝置為唯讀權限，無法核准工具呼叫。",
    newTitle: "新增會話", ws: "工作區", titleOpt: "標題（選填）", titlePh: "例如：修復登入問題",
    cancel: "取消", create: "建立", jump: "↓ 回到最新",
    reasoning: "思考過程", compacted: "已壓縮上下文", cancelled: "本輪已取消",
    todoTitle: "任務清單", args: "參數", output: "輸出",
    rename: "重新命名", pin: "置頂", unpin: "取消置頂", archive: "封存", unarchive: "取消封存",
    exportMd: "匯出 Markdown", del: "刪除", delConfirm: "確定要永久刪除此會話嗎？",
    renamePrompt: "請輸入新會話標題：",
    acpTitle: "壓縮 / ACP 狀態", refresh: "重新整理", compactNow: "立即壓縮",
    acpActive: "活躍塊數", acpFolded: "累計折疊", acpCcr: "CCR 卸載 / 取回",
    acpRanges: "可壓縮範圍", acpEmpty: "暫無壓縮塊。",
    modeAgent: "智慧體", modePlan: "規劃", modeGoal: "目標",
    permAsk: "詢問", permEdits: "允許編輯", permAuto: "全自動",
    thinkOff: "思考：關", thinkLow: "思考：低", thinkMed: "思考：中", thinkHigh: "思考：高",
    attachErr: "最多 5 個檔案，單檔不超過 10 MiB，總計不超過 20 MiB。", needSess: "請先選擇一個會話。",
    lang: "繁", stClaude: "Claude", stSteel: "淬鋼", stMist: "霧白", defaultWs: "預設工作區",
    compactSent: "已發起上下文壓縮。", saved: "已更新。", deleted: "會話已刪除。",
    slashNew: "新增會話", slashCompact: "壓縮目前上下文",
    slashAcp: "開啟 ACP 壓縮面板", slashExport: "匯出為 Markdown",
    slashStop: "停止目前執行"
  }
};
const LANGS = ["en", "zh-CN", "zh-TW"];
const STYLES = ["claude", "steel", "mist"];
const isMobile = () => matchMedia("(max-width:768px)").matches;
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
let style = localStorage.getItem("quench_webui_style") || "claude";
if (!STYLES.includes(style)) style = "claude";
document.documentElement.dataset.theme = theme;
document.documentElement.dataset.style = style;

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
  passwordEnabled: false,
  showArchived: false,
  deviceName: "Device",
  selectedFiles: [],
  renderedRecordSig: "",
  collapsedGroups: new Set(),
  expandedGroups: new Set(),
  menuTargetId: null,
  acItems: [],
  acMode: null,
  toastTimer: null
};

function showToast(msg) {
  const el = document.getElementById("toast");
  el.textContent = msg;
  el.classList.add("show");
  clearTimeout(state.toastTimer);
  state.toastTimer = setTimeout(() => el.classList.remove("show"), 2400);
}

function applyThemeIcon() {
  document.getElementById("theme-ico").innerHTML = theme === "dark"
    ? '<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/>'
    : '<path d="M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8Z"/>';
}
function applyStylePills() {
  document.documentElement.dataset.style = style;
  document.querySelectorAll("[data-style-opt]").forEach(b => b.classList.toggle("active", b.getAttribute("data-style-opt") === style));
}
function applyI18n() {
  document.documentElement.lang = lang;
  document.getElementById("new-sess-lbl").textContent = tr("newBtn");
  document.getElementById("sess-search").placeholder = tr("search");
  document.getElementById("logout-btn").textContent = tr("signOut");
  document.getElementById("toggle-arch-btn").textContent = tr("archived");
  document.getElementById("toggle-arch-btn").classList.toggle("active", state.showArchived);
  document.getElementById("prompt").placeholder = tr("placeholder");
  document.getElementById("cap-hint").textContent = tr("hint");
  document.getElementById("jump-btn").textContent = tr("jump");
  document.getElementById("lang-btn").textContent = tr("lang");
  document.getElementById("m-title").textContent = tr("newTitle");
  document.getElementById("m-ws-lbl").textContent = tr("ws");
  document.getElementById("m-name-lbl").textContent = tr("titleOpt");
  document.getElementById("m-name").placeholder = tr("titlePh");
  document.getElementById("m-cancel").textContent = tr("cancel");
  document.getElementById("m-create").textContent = tr("create");
  document.getElementById("acp-title").textContent = tr("acpTitle");
  document.getElementById("acp-refresh").textContent = tr("refresh");
  document.getElementById("acp-compact").textContent = tr("compactNow");
  document.getElementById("st-claude").textContent = tr("stClaude");
  document.getElementById("st-steel").textContent = tr("stSteel");
  document.getElementById("st-mist").textContent = tr("stMist");
  const am = document.getElementById("agent-mode-sel");
  am.options[0].textContent = tr("modeAgent"); am.options[1].textContent = tr("modePlan"); am.options[2].textContent = tr("modeGoal");
  const pm = document.getElementById("perm-mode-sel");
  pm.options[0].textContent = tr("permAsk"); pm.options[1].textContent = tr("permEdits"); pm.options[2].textContent = tr("permAuto");
  const tm = document.getElementById("think-sel");
  tm.options[0].textContent = tr("thinkOff"); tm.options[1].textContent = tr("thinkLow"); tm.options[2].textContent = tr("thinkMed"); tm.options[3].textContent = tr("thinkHigh");
  applyThemeIcon();
  applyStylePills();
  state.renderedRecordSig = "";
  renderStatusChip();
  renderDeviceFooter();
  renderApprovals();
  renderSessions();
  renderTimeline(false);
}

function esc(s) {
  return String(s || "").replace(/[&<>"']/g, c => ({ "&":"&amp;","<":"&lt;",">":"&gt;","\"":"&quot;","'":"&#39;" }[c]));
}
function fmtTokens(n) {
  const v = Number(n || 0);
  if (!v) return "";
  if (v >= 1_000_000) return (v / 1_000_000).toFixed(1) + "M tok";
  if (v >= 1_000) return (v / 1_000).toFixed(1) + "k tok";
  return v + " tok";
}
function fmtRelTime(ms) {
  if (!ms) return "";
  const d = new Date(ms);
  const now = new Date();
  if (d.toDateString() === now.toDateString()) return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  return d.toLocaleDateString([], { month: "numeric", day: "numeric" });
}
function wsName(p) {
  if (!p) return "General";
  const parts = String(p).replace(/[\\/]+$/, "").split(/[\\/]/);
  return parts[parts.length - 1] || p;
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
  let inList = null, tableBuf = [];
  const closeList = () => { if (inList) { out.push(`</${inList}>`); inList = null; } };
  const flushTable = () => {
    if (!tableBuf.length) return;
    const isSep = (l) => /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)+\|?\s*$/.test(l);
    if (tableBuf.length >= 2 && isSep(tableBuf[1])) {
      const cells = (l) => l.trim().replace(/^\|/, "").replace(/\|$/, "").split("|").map(c => c.trim());
      const th = cells(tableBuf[0]).map(c => `<th>${c}</th>`).join("");
      const bodyRows = tableBuf.slice(2).map(r => `<tr>${cells(r).map(c => `<td>${c}</td>`).join("")}</tr>`).join("");
      out.push(`<table><thead><tr>${th}</tr></thead><tbody>${bodyRows}</tbody></table>`);
    } else {
      for (const l of tableBuf) out.push(`<p>${l}</p>`);
    }
    tableBuf = [];
  };
  for (const line of lines) {
    if (/^\s*\|.+\|\s*$/.test(line)) { closeList(); tableBuf.push(line); continue; }
    flushTable();
    if (/^\u0000CODE_(\d+)\u0000$/.test(line)) { closeList(); out.push(line); continue; }
    if (/^\s*(-{3,}|\*{3,})\s*$/.test(line)) { closeList(); out.push("<hr>"); continue; }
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
  flushTable();
  const joined = out.join("\n").replace(/\u0000CODE_(\d+)\u0000/g, (_, idx) => {
    const b = blocks[Number(idx)];
    return `<div class="code-wrap"><div class="code-head"><span>${esc(b.lang)}</span><button type="button" class="copy-btn" data-copy-code="${idx}">${esc(tr("copy"))}</button></div><pre><code>${esc(b.code.replace(/\n$/, ""))}</code></pre></div>`;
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
  mc.className = "chip " + (state.allowLan ? "ok" : "");
  const pc = document.getElementById("perm-chip");
  pc.textContent = state.canApprove ? tr("canApprove") : tr("readOnly");
  pc.className = "chip " + (state.canApprove ? "ok" : "warn");
  document.getElementById("perm-mode-sel").disabled = !state.canApprove;
}

function renderStatusChip() {
  const chip = document.getElementById("status-chip");
  const sendBtn = document.getElementById("send-btn");
  const stopBtn = document.getElementById("stop-btn");
  const hasAppr = state.approvals.some(a => !state.activeId || a.session_id === state.activeId);
  const st = (state.sessionState || "idle").toLowerCase();
  let text = tr("idle"), cls = "chip", busy = false;
  if (hasAppr) { text = tr("approval"); cls = "chip warn"; busy = true; }
  else if (st.includes("error") || st.includes("fail")) { text = tr("error"); cls = "chip err"; }
  else if (st.includes("tool") || st.includes("run")) { text = tr("tool"); cls = "chip busy"; busy = true; }
  else if (st !== "idle" && st !== "completed" && st !== "cancelled") { text = tr("thinking"); cls = "chip busy"; busy = true; }
  chip.textContent = text; chip.className = cls;
  sendBtn.hidden = busy; stopBtn.hidden = !busy;
}

function openSessionMenu(sessionId, anchorEl) {
  state.menuTargetId = sessionId;
  const s = state.sessions.find(x => x.id === sessionId);
  if (!s) return;
  const menu = document.getElementById("sess-menu");
  document.getElementById("cm-rename").textContent = tr("rename");
  document.getElementById("cm-pin").textContent = s.pinned ? tr("unpin") : tr("pin");
  document.getElementById("cm-archive").textContent = s.archived ? tr("unarchive") : tr("archive");
  document.getElementById("cm-export").textContent = tr("exportMd");
  const delBtn = document.getElementById("cm-delete");
  delBtn.textContent = tr("del");
  delBtn.disabled = !state.canApprove;
  const rect = anchorEl.getBoundingClientRect();
  menu.style.left = Math.min(rect.left, window.innerWidth - 170) + "px";
  menu.style.top = Math.min(rect.bottom + 4, window.innerHeight - 190) + "px";
  menu.classList.add("open");
}
function closeSessionMenu() {
  document.getElementById("sess-menu").classList.remove("open");
  state.menuTargetId = null;
}
document.addEventListener("click", (e) => {
  const menu = document.getElementById("sess-menu");
  if (menu.classList.contains("open") && !menu.contains(e.target) && !e.target.closest(".sess-more")) {
    closeSessionMenu();
  }
});

function renderSessionItem(s) {
  const wrap = document.createElement("div"); wrap.className = "sess-wrap";
  const btn = document.createElement("button");
  btn.type = "button";
  btn.className = "sess" + (s.id === state.activeId ? " active" : "") + (s.archived ? " archived" : "");
  const pendingAppr = s.pending_approval || state.approvals.some(a => a.session_id === s.id);
  if (pendingAppr) { const d = document.createElement("span"); d.className = "ind appr"; btn.appendChild(d); }
  else if (s.running) { const d = document.createElement("span"); d.className = "ind run"; btn.appendChild(d); }
  const main = document.createElement("div"); main.className = "sess-main";
  const title = document.createElement("div"); title.className = "sess-title"; title.textContent = s.title || s.id;
  main.appendChild(title);
  const subParts = [];
  if (s.model) subParts.push(s.model);
  const when = fmtRelTime(s.updated_at_ms || s.last_user_message_at_ms);
  if (when) subParts.push(when);
  if (subParts.length) {
    const sub = document.createElement("div"); sub.className = "sess-sub"; sub.textContent = subParts.join(" · ");
    main.appendChild(sub);
  }
  btn.appendChild(main);
  btn.onclick = () => selectSession(s.id);
  const more = document.createElement("button");
  more.type = "button"; more.className = "sess-more"; more.textContent = "⋯"; more.title = "Actions";
  more.onclick = (e) => { e.stopPropagation(); openSessionMenu(s.id, more); };
  wrap.append(btn, more);
  return wrap;
}

function renderSessions() {
  const q = document.getElementById("sess-search").value.trim().toLowerCase();
  const list = document.getElementById("sess-list");
  const filtered = state.sessions.filter(s =>
    !q || (s.title || "").toLowerCase().includes(q) || (s.workspace || "").toLowerCase().includes(q)
  );
  const frag = document.createDocumentFragment();
  const pinned = filtered.filter(s => s.pinned);
  if (pinned.length) {
    const sec = document.createElement("div"); sec.className = "sb-section";
    const gh = document.createElement("div"); gh.className = "sb-group-btn"; gh.textContent = tr("pinned");
    sec.appendChild(gh);
    const itemsEl = document.createElement("div"); itemsEl.className = "sb-group-items";
    for (const s of pinned) itemsEl.appendChild(renderSessionItem(s));
    sec.appendChild(itemsEl); frag.appendChild(sec);
  }
  const groups = new Map();
  for (const s of filtered.filter(x => !x.pinned)) {
    const key = wsName(s.workspace);
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(s);
  }
  for (const [g, items] of groups) {
    const sec = document.createElement("div"); sec.className = "sb-section";
    const collapsed = !q && state.collapsedGroups.has(g);
    const gh = document.createElement("button"); gh.type = "button"; gh.className = "sb-group-btn";
    gh.innerHTML = `<svg class="ico sm" viewBox="0 0 24 24">${collapsed ? '<path d="m9 18 6-6-6-6"/>' : '<path d="m6 9 6 6 6-6"/>'}</svg>`;
    const gn = document.createElement("span"); gn.className = "sb-group-name"; gn.textContent = g;
    const gc = document.createElement("span"); gc.className = "sb-group-cnt"; gc.textContent = String(items.length);
    gh.append(gn, gc);
    gh.onclick = () => {
      if (state.collapsedGroups.has(g)) state.collapsedGroups.delete(g); else state.collapsedGroups.add(g);
      renderSessions();
    };
    sec.appendChild(gh);
    if (!collapsed) {
      const itemsEl = document.createElement("div"); itemsEl.className = "sb-group-items";
      const showAll = !!q || state.expandedGroups.has(g) || items.slice(5).some(x => x.id === state.activeId);
      const visible = showAll ? items : items.slice(0, 5);
      for (const s of visible) itemsEl.appendChild(renderSessionItem(s));
      if (!q && items.length > 5 && !items.slice(5).some(x => x.id === state.activeId)) {
        const mb = document.createElement("button"); mb.type = "button"; mb.className = "more-btn";
        mb.textContent = showAll ? tr("showLess") : `${tr("showMore")} (${items.length - 5})`;
        mb.onclick = () => {
          if (state.expandedGroups.has(g)) state.expandedGroups.delete(g); else state.expandedGroups.add(g);
          renderSessions();
        };
        itemsEl.appendChild(mb);
      }
      sec.appendChild(itemsEl);
    }
    frag.appendChild(sec);
  }
  list.replaceChildren(frag);
  const active = state.sessions.find(s => s.id === state.activeId);
  document.getElementById("active-title").textContent = active ? (active.title || active.id) : "Quench";
  const wsBadge = document.getElementById("active-ws");
  if (active && active.workspace) { wsBadge.textContent = wsName(active.workspace); wsBadge.hidden = false; }
  else wsBadge.hidden = true;
  const usageChip = document.getElementById("usage-chip");
  const totalTok = active ? Number(active.prompt_tokens || 0) + Number(active.completion_tokens || 0) : 0;
  if (totalTok > 0) { usageChip.textContent = fmtTokens(totalTok); usageChip.hidden = false; }
  else usageChip.hidden = true;
  if (active) {
    if (active.agent_mode) document.getElementById("agent-mode-sel").value = String(active.agent_mode).toLowerCase();
    if (active.permission_mode) {
      const pm = String(active.permission_mode).toLowerCase();
      document.getElementById("perm-mode-sel").value = pm.includes("auto") ? "auto" : pm.includes("edit") ? "accept_edits" : "ask";
    }
    if (active.model_selection && active.model_selection.thinking_level) {
      document.getElementById("think-sel").value = String(active.model_selection.thinking_level).toLowerCase();
    }
  }
}

function renderModels() {
  const sel = document.getElementById("model-sel");
  const active = state.sessions.find(s => s.id === state.activeId);
  const curModel = active ? active.model : "";
  const opts = state.models.length ? state.models : (curModel ? [{ model: curModel, label: curModel }] : []);
  sel.replaceChildren(...opts.map(m => {
    const o = document.createElement("option");
    o.value = m.model; o.textContent = m.label || m.model;
    if (m.model === curModel) o.selected = true;
    return o;
  }));
  sel.disabled = !opts.length;
}

function isNearBottom(el) { return el.scrollHeight - el.scrollTop - el.clientHeight < 120; }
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
function summarizeArgs(args) {
  if (!args || typeof args !== "object") return "";
  for (const k of ["command", "CommandLine", "Path", "path", "file_path", "url", "query", "toolSummary"]) {
    if (typeof args[k] === "string" && args[k].trim()) return args[k].trim().replace(/\s+/g, " ").slice(0, 140);
  }
  const s = JSON.stringify(args);
  return s === "{}" ? "" : s.slice(0, 140);
}
function renderTodoStrip(items) {
  const slot = document.getElementById("todo-slot");
  if (!Array.isArray(items) || !items.length) { slot.replaceChildren(); return; }
  const done = items.filter(t => t.status === "completed").length;
  const det = document.createElement("details"); det.className = "todo-strip";
  const sum = document.createElement("summary"); sum.textContent = `${tr("todoTitle")} · ${done}/${items.length}`;
  det.appendChild(sum);
  const box = document.createElement("div"); box.className = "todo-items";
  for (const t of items) {
    const row = document.createElement("div"); row.className = "todo-row" + (t.status === "completed" ? " done" : "");
    const dot = document.createElement("span"); dot.className = "todo-dot " + (t.status || "pending");
    const txt = document.createElement("span"); txt.textContent = t.content || t.title || "";
    row.append(dot, txt); box.appendChild(row);
  }
  det.appendChild(box); slot.replaceChildren(det);
}

function renderTimeline(forceScroll = false) {
  const log = document.getElementById("log");
  const stream = document.getElementById("stream");
  const stick = forceScroll || isNearBottom(log);
  const lastRec = state.records.length ? state.records[state.records.length - 1] : null;
  const sig = state.activeId + "|" + state.records.length + "|" + lang + "|" +
    (lastRec ? (lastRec.kind + ":" + (lastRec.content || lastRec.output || "").length) : "");

  if (sig !== state.renderedRecordSig) {
    state.renderedRecordSig = sig;
    const frag = document.createDocumentFragment();
    let latestTodos = [];
    if (!state.activeId || !state.records.length) {
      const w = document.createElement("div"); w.className = "welcome";
      const logo = document.createElement("div"); logo.className = "welcome-logo";
      logo.innerHTML = '<svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="11" r="6.5"/><path d="M16.8 15.8 20.5 19.5"/></svg>';
      const h2 = document.createElement("h2"); h2.textContent = tr("welcomeTitle");
      const p = document.createElement("p"); p.textContent = tr("welcomeDesc");
      const starters = document.createElement("div"); starters.className = "starters";
      for (const s of tr("starters")) {
        const b = document.createElement("button"); b.type = "button"; b.className = "starter"; b.textContent = s;
        b.onclick = () => { promptEl.value = s; promptEl.dispatchEvent(new Event("input")); promptEl.focus(); };
        starters.appendChild(b);
      }
      w.append(logo, h2, p, starters); frag.appendChild(w);
    } else {
      const toolElements = new Map();
      let userTurnIdx = -1;
      for (const r of state.records) {
        if (r.kind === "todos_updated" && Array.isArray(r.items)) { latestTodos = r.items; continue; }
        if (r.kind === "user_message" || r.kind === "supplement") {
          const isFullTurn = r.kind === "user_message";
          if (isFullTurn) userTurnIdx++;
          const turnCopy = userTurnIdx;
          const row = document.createElement("div"); row.className = "user-row";
          const b = document.createElement("div"); b.className = "user-bubble" + (!isFullTurn ? " supplement" : "");
          if (Array.isArray(r.images) && r.images.length) {
            const imgs = document.createElement("div"); imgs.className = "user-imgs";
            for (const url of r.images) {
              if (typeof url === "string" && url.startsWith("data:image/")) {
                const im = document.createElement("img"); im.src = url; im.alt = "attachment"; imgs.appendChild(im);
              }
            }
            if (imgs.childNodes.length) b.appendChild(imgs);
          }
          if (r.content) b.appendChild(document.createTextNode(r.content));
          row.appendChild(b);
          const acts = document.createElement("div"); acts.className = "msg-actions";
          const cp = document.createElement("button"); cp.type = "button"; cp.textContent = tr("copy");
          cp.onclick = async () => { try { await navigator.clipboard.writeText(r.content || ""); cp.textContent = tr("copied"); setTimeout(() => cp.textContent = tr("copy"), 1200); } catch (_) {} };
          acts.appendChild(cp);
          if (isFullTurn && state.canApprove && state.activeId) {
            const rr = document.createElement("button"); rr.type = "button"; rr.textContent = tr("rerun");
            rr.onclick = async () => {
              const { ok, data } = await api("/api/rewind", {
                method: "POST", headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ session_id: state.activeId, turn: turnCopy, resend: true })
              });
              if (!ok) showToast(data.error || "Failed");
              else setTimeout(() => loadRecords(true), 350);
            };
            acts.appendChild(rr);
          }
          row.appendChild(acts);
          frag.appendChild(row);
        } else if (r.kind === "assistant_message") {
          if (r.reasoning_content && r.reasoning_content.trim()) {
            const det = document.createElement("details"); det.className = "reasoning";
            const sum = document.createElement("summary");
            sum.innerHTML = `<svg class="ico sm" viewBox="0 0 24 24"><path d="m9 18 6-6-6-6"/></svg>`;
            const lbl = document.createElement("span"); lbl.textContent = tr("reasoning"); sum.appendChild(lbl);
            const body = document.createElement("div"); body.className = "r-body"; body.textContent = r.reasoning_content;
            det.append(sum, body); frag.appendChild(det);
          }
          if (r.content && r.content.trim()) {
            const blk = document.createElement("div"); blk.className = "asst-block";
            const body = document.createElement("div"); body.className = "md";
            const md = renderMarkdown(r.content); body.innerHTML = md.html; bindCopyButtons(body, md.blocks);
            blk.appendChild(body);
            const meta = document.createElement("div"); meta.className = "msg-actions always";
            const copyBtn = document.createElement("button"); copyBtn.type = "button"; copyBtn.textContent = tr("copy");
            copyBtn.onclick = async () => { try { await navigator.clipboard.writeText(r.content); copyBtn.textContent = tr("copied"); setTimeout(() => copyBtn.textContent = tr("copy"), 1200); } catch (_) {} };
            meta.appendChild(copyBtn);
            const t = fmtRelTime(r.timestamp_ms); if (t) { const ts = document.createElement("span"); ts.textContent = t; meta.appendChild(ts); }
            blk.appendChild(meta); frag.appendChild(blk);
          }
        } else if (r.kind === "tool_call_requested") {
          const det = document.createElement("details"); det.className = "tool-step";
          const sum = document.createElement("summary");
          const dot = document.createElement("span"); dot.className = "ind run";
          const name = document.createElement("span"); name.className = "t-name"; name.textContent = r.tool_name || "tool";
          const arg = document.createElement("span"); arg.className = "t-arg"; arg.textContent = summarizeArgs(r.arguments);
          sum.append(dot, name, arg);
          const tb = document.createElement("div"); tb.className = "t-body";
          if (r.arguments && Object.keys(r.arguments).length) {
            const al = document.createElement("div"); al.className = "t-lbl"; al.textContent = tr("args");
            const ap = document.createElement("pre"); ap.textContent = JSON.stringify(r.arguments, null, 2).slice(0, 3000);
            tb.append(al, ap);
          }
          det.append(sum, tb);
          if (r.call_id) toolElements.set(r.call_id, { dot, tb });
          frag.appendChild(det);
        } else if (r.kind === "tool_call_finished" || r.kind === "tool_result") {
          const cid = r.call_id;
          const outText = String(r.output ?? r.content ?? "").slice(0, 4000);
          const isErr = !!r.is_error;
          if (cid && toolElements.has(cid)) {
            const { dot, tb } = toolElements.get(cid);
            dot.className = "ind"; dot.style.background = isErr ? "var(--err)" : "var(--ok)";
            const ol = document.createElement("div"); ol.className = "t-lbl"; ol.textContent = tr("output");
            const op = document.createElement("pre"); op.textContent = outText;
            if (isErr) op.style.color = "var(--err)";
            tb.append(ol, op);
          } else {
            const det = document.createElement("details"); det.className = "tool-step";
            const sum = document.createElement("summary");
            const dot = document.createElement("span"); dot.className = "ind"; dot.style.background = isErr ? "var(--err)" : "var(--ok)";
            const name = document.createElement("span"); name.className = "t-name"; name.textContent = r.tool_name || r.name || "tool";
            sum.append(dot, name);
            const tb = document.createElement("div"); tb.className = "t-body";
            const op = document.createElement("pre"); op.textContent = outText;
            tb.appendChild(op); det.append(sum, tb); frag.appendChild(det);
          }
        } else if (r.kind === "compacted") {
          const dc = document.createElement("div"); dc.className = "divider-card";
          dc.textContent = `${tr("compacted")} · ${r.before_messages || 0} → ${r.after_messages || 0}`;
          frag.appendChild(dc);
        } else if (r.kind === "turn_cancelled") {
          const dc = document.createElement("div"); dc.className = "divider-card"; dc.textContent = tr("cancelled");
          frag.appendChild(dc);
        } else if (r.kind === "error") {
          const ec = document.createElement("div"); ec.className = "err-card"; ec.textContent = r.message || tr("error");
          frag.appendChild(ec);
        }
      }
      const st = (state.sessionState || "idle").toLowerCase();
      if (st === "idle" || st === "completed" || st === "error" || st === "cancelled") {
        for (const [, { dot }] of toolElements) {
          if (dot.classList.contains("run")) { dot.className = "ind"; dot.style.background = "var(--muted)"; }
        }
      }
    }
    renderTodoStrip(latestTodos);
    const existingStream = document.getElementById("stream-bubble");
    stream.replaceChildren(frag);
    if (existingStream && state.streamText) stream.appendChild(existingStream);
  }

  let sb = document.getElementById("stream-bubble");
  if (state.streamText) {
    if (!sb) {
      sb = document.createElement("div"); sb.id = "stream-bubble"; sb.className = "asst-block";
      const body = document.createElement("div"); body.className = "md"; sb.appendChild(body);
      stream.appendChild(sb);
    }
    const body = sb.querySelector(".md");
    const md = renderMarkdown(state.streamText);
    body.innerHTML = md.html + '<span class="stream-cursor"></span>';
    bindCopyButtons(body, md.blocks);
  } else if (sb) sb.remove();

  if (stick) { log.scrollTop = log.scrollHeight; document.getElementById("jump-btn").classList.remove("show"); }
  else document.getElementById("jump-btn").classList.add("show");
}

function renderApprovals() {
  const tray = document.getElementById("approvals-tray");
  const list = state.approvals.filter(a => !state.activeId || a.session_id === state.activeId);
  const frag = document.createDocumentFragment();
  for (const a of list) {
    const card = document.createElement("div"); card.className = "appr-card";
    const title = document.createElement("div"); title.className = "appr-title"; title.textContent = a.title || a.kind || tr("approval");
    card.appendChild(title);
    if (a.detail) { const det = document.createElement("div"); det.className = "appr-detail"; det.textContent = a.detail; card.appendChild(det); }
    if (a.diff) {
      const diff = document.createElement("div"); diff.className = "appr-diff";
      for (const ln of String(a.diff).split("\n").slice(0, 140)) {
        const el = document.createElement("div");
        el.className = "diff-line" + (ln.startsWith("+") && !ln.startsWith("+++") ? " diff-add" : ln.startsWith("-") && !ln.startsWith("---") ? " diff-del" : ln.startsWith("@@") ? " diff-hunk" : "");
        el.textContent = ln; diff.appendChild(el);
      }
      card.appendChild(diff);
    }
    const reasonInput = document.createElement("input");
    reasonInput.type = "text"; reasonInput.className = "appr-reason"; reasonInput.placeholder = tr("reasonPh");
    reasonInput.disabled = !state.canApprove;
    const actions = document.createElement("div"); actions.className = "appr-actions";
    const allow = document.createElement("button"); allow.type = "button"; allow.className = "icon-btn primary";
    allow.textContent = tr("allow"); allow.disabled = !state.canApprove;
    allow.onclick = () => sendApprove(a.session_id, a.call_id, true, false, "");
    const allowSess = document.createElement("button"); allowSess.type = "button"; allowSess.className = "icon-btn bordered";
    allowSess.textContent = tr("allowSess"); allowSess.disabled = !state.canApprove;
    allowSess.onclick = () => sendApprove(a.session_id, a.call_id, true, true, "");
    const deny = document.createElement("button"); deny.type = "button"; deny.className = "icon-btn danger";
    deny.textContent = tr("deny"); deny.disabled = !state.canApprove;
    deny.onclick = () => sendApprove(a.session_id, a.call_id, false, false, reasonInput.value);
    actions.append(allow, allowSess, deny);
    if (!state.canApprove) {
      const hint = document.createElement("span");
      hint.style.fontSize = "12px"; hint.style.color = "var(--muted)"; hint.textContent = tr("noApprovePerm");
      actions.appendChild(hint);
    }
    card.append(reasonInput, actions); frag.appendChild(card);
  }
  tray.replaceChildren(frag);
  renderStatusChip();
}

async function sendApprove(sessionId, callId, allow, allowSession, reason) {
  const { ok, data } = await api("/api/approve", {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ session_id: sessionId, call_id: callId, allow, allow_session: allowSession, reason: reason || null })
  });
  if (!ok) { document.getElementById("chat-error").textContent = data.error || "Failed"; return; }
  state.approvals = state.approvals.filter(a => !(a.session_id === sessionId && a.call_id === callId));
  renderApprovals();
}

async function loadStatus() {
  const { ok, data } = await api("/api/status");
  if (!ok) return;
  state.allowLan = !!data.allow_lan;
  state.passwordEnabled = !!data.password_enabled;
  state.canApprove = data.can_approve !== false;
  state.deviceName = data.device_name || "Device";
  if (Array.isArray(data.pending_approvals)) state.approvals = data.pending_approvals;
  if (Array.isArray(data.models)) state.models = data.models;
  if (Array.isArray(data.workspaces)) state.workspaces = data.workspaces;
  renderDeviceFooter(); renderModels(); renderApprovals();
}

async function loadSessions() {
  const url = state.showArchived ? "/api/sessions?include_archived=1" : "/api/sessions";
  const { ok, data } = await api(url);
  if (!ok || !Array.isArray(data)) return;
  state.sessions = data;
  if (!state.activeId && data.length) {
    state.activeId = data[0].id; localStorage.setItem("quench_webui_session", state.activeId);
  } else if (state.activeId && !data.some(s => s.id === state.activeId)) {
    state.activeId = data.length ? data[0].id : "";
  }
  const active = data.find(s => s.id === state.activeId);
  if (active && active.state) state.sessionState = active.state;
  renderSessions(); renderModels(); renderStatusChip();
}

async function loadRecords(forceScroll = false) {
  if (!state.activeId) { state.records = []; renderTimeline(forceScroll); return; }
  const { ok, data } = await api("/api/sessions/" + encodeURIComponent(state.activeId));
  if (!ok || !Array.isArray(data)) return;
  state.records = data;
  renderTimeline(forceScroll);
}

function selectSession(id) {
  state.activeId = id; state.streamText = ""; state.renderedRecordSig = "";
  localStorage.setItem("quench_webui_session", id);
  const s = state.sessions.find(x => x.id === id);
  state.sessionState = s && s.state ? s.state : "idle";
  if (isMobile()) document.getElementById("app").classList.remove("sb-mobile-open");
  renderSessions(); renderModels(); renderApprovals(); loadRecords(true);
}

async function renameSession(id) {
  const s = state.sessions.find(x => x.id === id);
  const next = prompt(tr("renamePrompt"), s ? s.title : "");
  if (!next || !next.trim()) return;
  const { ok, data } = await api("/api/sessions/rename", {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ session_id: id, title: next.trim() })
  });
  if (ok) { showToast(tr("saved")); await loadSessions(); }
  else showToast(data.error || "Failed");
}

async function exportSession(id) {
  if (!id) return;
  const res = await fetch(`/api/sessions/${encodeURIComponent(id)}/export`);
  if (!res.ok) { showToast("Export failed"); return; }
  const blob = await res.blob();
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob); a.download = `${id}.md`; a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 1500);
}

async function openAcpModal() {
  if (!state.activeId) return;
  document.getElementById("acp-modal").classList.add("open");
  await refreshAcpModal();
}
async function refreshAcpModal() {
  const body = document.getElementById("acp-body");
  body.textContent = "…";
  const { ok, data } = await api(`/api/sessions/${encodeURIComponent(state.activeId)}/acp`);
  if (!ok || !data) { body.textContent = tr("acpEmpty"); return; }
  const pct = data.window_tokens > 0 ? Math.min(100, Math.round((data.context_tokens / data.window_tokens) * 100)) : 0;
  const wrap = document.createElement("div"); wrap.style.display = "flex"; wrap.style.flexDirection = "column"; wrap.style.gap = "10px";
  const barWrap = document.createElement("div"); barWrap.className = "acp-bar";
  const fill = document.createElement("div"); fill.className = "acp-fill"; fill.style.width = Math.max(2, pct) + "%";
  barWrap.appendChild(fill);
  const pctLbl = document.createElement("div"); pctLbl.style.fontSize = "12px"; pctLbl.style.color = "var(--text-2)";
  pctLbl.textContent = `${fmtTokens(data.context_tokens) || "0"} / ${fmtTokens(data.window_tokens) || "0"} (${pct}%) · T1:${data.tier_counts[0]} T2:${data.tier_counts[1]} T3:${data.tier_counts[2]}`;
  const grid = document.createElement("div"); grid.className = "acp-stats";
  const mkStat = (k, v) => { const d = document.createElement("div"); d.className = "acp-stat"; const ke = document.createElement("div"); ke.className = "k"; ke.textContent = k; const ve = document.createElement("div"); ve.className = "v"; ve.textContent = v; d.append(ke, ve); return d; };
  grid.append(
    mkStat(tr("acpActive"), `${data.active_block_count} / ${data.total_created_blocks}`),
    mkStat(tr("acpFolded"), fmtTokens(data.cumulative_compressed_tokens) || "0"),
    mkStat(tr("acpCcr"), `${data.ccr_stored_count} / ${data.ccr_retrieval_count}`),
    mkStat(tr("acpRanges"), String((data.compressible_ranges || []).length))
  );
  wrap.append(pctLbl, barWrap, grid);
  const blocks = (data.blocks || []).filter(b => !b.retired);
  if (!blocks.length) {
    const em = document.createElement("div"); em.style.color = "var(--muted)"; em.style.fontSize = "12.5px"; em.textContent = tr("acpEmpty");
    wrap.appendChild(em);
  } else {
    for (const b of blocks) {
      const det = document.createElement("details"); det.className = "acp-blk";
      const sum = document.createElement("summary");
      const l = document.createElement("span"); l.textContent = `${b.block_id} [T${b.tier}] ${b.start_ref || ""}–${b.end_ref || ""}`;
      const r = document.createElement("span"); r.style.color = "var(--muted)"; r.textContent = `${fmtTokens(b.compressed_tokens)} → ${fmtTokens(b.summary_tokens)}`;
      sum.append(l, r);
      const pre = document.createElement("pre"); pre.textContent = b.summary || "";
      det.append(sum, pre); wrap.appendChild(det);
    }
  }
  body.replaceChildren(wrap);
}

async function triggerCompact() {
  if (!state.activeId) return;
  await api("/api/compact", {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ session_id: state.activeId })
  });
  showToast(tr("compactSent"));
}

async function pushModes(patch) {
  if (!state.activeId) return;
  const { ok, data } = await api("/api/modes", {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ session_id: state.activeId, ...patch })
  });
  if (!ok) showToast(data.error || "Failed");
}

function toggleSidebar() {
  const app = document.getElementById("app");
  if (isMobile()) app.classList.toggle("sb-mobile-open"); else app.classList.toggle("sb-collapsed");
}

function renderAttachments() {
  const box = document.getElementById("attach-list");
  box.replaceChildren(...state.selectedFiles.map((file, idx) => {
    const chip = document.createElement("span"); chip.className = "attach-chip";
    if (file.type && file.type.startsWith("image/")) {
      const im = document.createElement("img"); im.src = URL.createObjectURL(file); chip.appendChild(im);
    }
    const nm = document.createElement("span"); nm.textContent = file.name;
    const rm = document.createElement("button"); rm.type = "button"; rm.textContent = "×";
    rm.onclick = () => { state.selectedFiles.splice(idx, 1); renderAttachments(); };
    chip.append(nm, rm); return chip;
  }));
}

function addIncomingFiles(incoming) {
  const err = document.getElementById("chat-error"); err.textContent = "";
  const next = state.selectedFiles.concat(Array.from(incoming || []));
  if (next.length > 5 || next.some(f => f.size > 10 * 1024 * 1024) || next.reduce((s, f) => s + f.size, 0) > 20 * 1024 * 1024) {
    err.textContent = tr("attachErr");
  } else {
    state.selectedFiles = next; renderAttachments();
  }
}

// Drag-and-drop & clipboard image paste
const appEl = document.getElementById("app");
appEl.addEventListener("dragover", (e) => { if (e.dataTransfer && e.dataTransfer.types.includes("Files")) { e.preventDefault(); appEl.classList.add("drag-over"); } });
appEl.addEventListener("dragleave", (e) => { if (e.target === appEl) appEl.classList.remove("drag-over"); });
appEl.addEventListener("drop", (e) => { appEl.classList.remove("drag-over"); if (e.dataTransfer && e.dataTransfer.files.length) { e.preventDefault(); addIncomingFiles(e.dataTransfer.files); } });

const promptEl = document.getElementById("prompt");
promptEl.addEventListener("paste", (e) => {
  const files = Array.from((e.clipboardData && e.clipboardData.files) || []);
  if (files.length) { e.preventDefault(); addIncomingFiles(files); }
});

// Slash commands & @ file mention autocomplete
function renderAcPopup(items) {
  const slot = document.getElementById("ac-slot");
  if (!items.length) { slot.replaceChildren(); state.acItems = []; return; }
  state.acItems = items;
  const pop = document.createElement("div"); pop.className = "ac-popup";
  for (const it of items) {
    const b = document.createElement("button"); b.type = "button"; b.className = "ac-item";
    const k = document.createElement("span"); k.className = "ac-k"; k.textContent = it.key;
    const d = document.createElement("span"); d.className = "ac-d"; d.textContent = it.desc || "";
    b.append(k, d); b.onclick = () => { it.apply(); slot.replaceChildren(); };
    pop.appendChild(b);
  }
  slot.replaceChildren(pop);
}
let mentionTimer = null;
promptEl.oninput = () => {
  promptEl.style.height = "auto";
  promptEl.style.height = Math.min(190, promptEl.scrollHeight) + "px";
  const val = promptEl.value;
  if (val.startsWith("/") && !val.includes(" ")) {
    const q = val.toLowerCase();
    const cmds = [
      { key: "/new", desc: tr("slashNew"), apply: () => { promptEl.value = ""; document.getElementById("new-sess-btn").click(); } },
      { key: "/compact", desc: tr("slashCompact"), apply: () => { promptEl.value = ""; triggerCompact(); } },
      { key: "/acp", desc: tr("slashAcp"), apply: () => { promptEl.value = ""; openAcpModal(); } },
      { key: "/export", desc: tr("slashExport"), apply: () => { promptEl.value = ""; exportSession(state.activeId); } },
      { key: "/stop", desc: tr("slashStop"), apply: () => { promptEl.value = ""; document.getElementById("stop-btn").click(); } },
    ].filter(c => c.key.startsWith(q));
    renderAcPopup(cmds);
    return;
  }
  const mAt = val.match(/@([^\s@]*)$/);
  const active = state.sessions.find(s => s.id === state.activeId);
  if (mAt && active && active.workspace) {
    clearTimeout(mentionTimer);
    mentionTimer = setTimeout(async () => {
      const { ok, data } = await api(`/api/files?workspace=${encodeURIComponent(active.workspace)}&q=${encodeURIComponent(mAt[1])}`);
      if (!ok || !Array.isArray(data)) { renderAcPopup([]); return; }
      renderAcPopup(data.slice(0, 12).map(p => ({
        key: p, desc: "",
        apply: () => { promptEl.value = val.slice(0, mAt.index) + "@" + p + " "; promptEl.focus(); }
      })));
    }, 150);
    return;
  }
  renderAcPopup([]);
};

promptEl.onkeydown = (e) => {
  if (e.key === "Escape") { renderAcPopup([]); return; }
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
    const t = promptEl.value.trim();
    if (t === "/new") { e.preventDefault(); promptEl.value = ""; renderAcPopup([]); document.getElementById("new-sess-btn").click(); return; }
    if (t === "/compact") { e.preventDefault(); promptEl.value = ""; renderAcPopup([]); triggerCompact(); return; }
    if (t === "/acp") { e.preventDefault(); promptEl.value = ""; renderAcPopup([]); openAcpModal(); return; }
    if (t === "/export") { e.preventDefault(); promptEl.value = ""; renderAcPopup([]); exportSession(state.activeId); return; }
    if (t === "/stop") { e.preventDefault(); promptEl.value = ""; renderAcPopup([]); document.getElementById("stop-btn").click(); return; }
    e.preventDefault();
    document.getElementById("composer").requestSubmit();
  }
};

document.getElementById("menu-btn").onclick = toggleSidebar;
document.getElementById("sb-hide-btn").onclick = toggleSidebar;
document.getElementById("backdrop").onclick = () => document.getElementById("app").classList.remove("sb-mobile-open");
document.getElementById("sess-search").oninput = renderSessions;
document.getElementById("active-title").onclick = () => { if (state.activeId) renameSession(state.activeId); };
document.getElementById("usage-chip").onclick = openAcpModal;
document.getElementById("export-btn").onclick = () => exportSession(state.activeId);
document.getElementById("acp-close").onclick = () => document.getElementById("acp-modal").classList.remove("open");
document.getElementById("acp-refresh").onclick = refreshAcpModal;
document.getElementById("acp-compact").onclick = triggerCompact;
document.getElementById("toggle-arch-btn").onclick = () => {
  state.showArchived = !state.showArchived;
  document.getElementById("toggle-arch-btn").classList.toggle("active", state.showArchived);
  loadSessions();
};
document.getElementById("cm-rename").onclick = () => { const id = state.menuTargetId; closeSessionMenu(); if (id) renameSession(id); };
document.getElementById("cm-pin").onclick = async () => {
  const id = state.menuTargetId; closeSessionMenu();
  const s = state.sessions.find(x => x.id === id); if (!s) return;
  const { ok } = await api("/api/sessions/pin", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ session_id: id, pinned: !s.pinned }) });
  if (ok) { showToast(tr("saved")); loadSessions(); }
};
document.getElementById("cm-archive").onclick = async () => {
  const id = state.menuTargetId; closeSessionMenu();
  const s = state.sessions.find(x => x.id === id); if (!s) return;
  const { ok } = await api("/api/sessions/archive", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ session_id: id, archived: !s.archived }) });
  if (ok) { showToast(tr("saved")); loadSessions(); }
};
document.getElementById("cm-export").onclick = () => { const id = state.menuTargetId; closeSessionMenu(); if (id) exportSession(id); };
document.getElementById("cm-delete").onclick = async () => {
  const id = state.menuTargetId; closeSessionMenu(); if (!id || !confirm(tr("delConfirm"))) return;
  const { ok, data } = await api("/api/sessions/delete", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ session_id: id }) });
  if (ok) { showToast(tr("deleted")); if (state.activeId === id) { state.activeId = ""; state.records = []; } await loadSessions(); await loadRecords(true); }
  else showToast(data.error || "Failed");
};
document.getElementById("jump-btn").onclick = () => { const log = document.getElementById("log"); log.scrollTop = log.scrollHeight; document.getElementById("jump-btn").classList.remove("show"); };
document.getElementById("log").onscroll = () => { if (isNearBottom(document.getElementById("log"))) document.getElementById("jump-btn").classList.remove("show"); };
document.getElementById("theme-btn").onclick = () => { theme = theme === "dark" ? "light" : "dark"; document.documentElement.dataset.theme = theme; localStorage.setItem("quench_webui_theme", theme); applyThemeIcon(); };
document.querySelectorAll("[data-style-opt]").forEach(btn => { btn.onclick = () => { style = btn.getAttribute("data-style-opt"); localStorage.setItem("quench_webui_style", style); applyStylePills(); }; });
document.getElementById("lang-btn").onclick = () => { lang = LANGS[(LANGS.indexOf(lang) + 1) % LANGS.length]; localStorage.setItem("quench_webui_lang", lang); applyI18n(); };
document.getElementById("logout-btn").onclick = async () => { await fetch("/api/logout", { method: "POST" }).catch(() => {}); location.href = "/"; };
document.getElementById("stop-btn").onclick = async () => { if (!state.activeId) return; await api("/api/stop", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ session_id: state.activeId }) }); };
document.getElementById("agent-mode-sel").onchange = (e) => pushModes({ agent_mode: e.target.value });
document.getElementById("perm-mode-sel").onchange = (e) => pushModes({ permission_mode: e.target.value });
document.getElementById("think-sel").onchange = (e) => pushModes({ thinking_level: e.target.value });
document.getElementById("model-sel").onchange = async (e) => {
  const model = e.target.value; if (!model) return;
  await api("/api/model", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ session_id: state.activeId || null, model }) });
};
document.getElementById("new-sess-btn").onclick = () => {
  const sel = document.getElementById("m-ws");
  const opts = state.workspaces.length ? state.workspaces : [];
  sel.replaceChildren(...opts.map(w => { const o = document.createElement("option"); o.value = w.path; o.textContent = w.name ? `${w.name} (${w.path})` : w.path; return o; }));
  if (!opts.length) { const o = document.createElement("option"); o.value = ""; o.textContent = tr("defaultWs"); sel.appendChild(o); }
  document.getElementById("m-name").value = ""; document.getElementById("new-modal").classList.add("open");
};
document.getElementById("m-cancel").onclick = () => document.getElementById("new-modal").classList.remove("open");
document.getElementById("new-form").onsubmit = async (e) => {
  e.preventDefault();
  const workspace = document.getElementById("m-ws").value || null;
  const title = document.getElementById("m-name").value.trim() || null;
  const { ok, data } = await api("/api/sessions/new", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ workspace, title }) });
  if (ok && data.id) { document.getElementById("new-modal").classList.remove("open"); await loadSessions(); selectSession(data.id); }
  else document.getElementById("chat-error").textContent = data.error || "Failed";
};
document.getElementById("attach-btn").onclick = () => document.getElementById("files").click();
document.getElementById("files").onchange = (e) => { addIncomingFiles(e.target.files); e.target.value = ""; };
document.getElementById("composer").onsubmit = async (e) => {
  e.preventDefault();
  const err = document.getElementById("chat-error"); const sendBtn = document.getElementById("send-btn");
  const prompt = promptEl.value; err.textContent = "";
  if (!prompt.trim() && !state.selectedFiles.length) return;
  if (state.selectedFiles.length && !state.activeId) { err.textContent = tr("needSess"); return; }
  sendBtn.disabled = promptEl.disabled = true;
  try {
    const attachments = [];
    for (const file of state.selectedFiles) {
      const data_url = await new Promise((resolve, reject) => {
        const fr = new FileReader(); fr.onload = () => resolve(fr.result); fr.onerror = () => reject(new Error("Could not read file.")); fr.readAsDataURL(file);
      });
      const mime = data_url.slice(5, data_url.indexOf(";base64,")) || "application/octet-stream";
      attachments.push({ name: file.name, mime, data_url });
    }
    const { ok, data } = await api("/api/chat", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ session_id: state.activeId || null, prompt, attachments }) });
    if (!ok || !data.ok) throw new Error(data.error || "Send failed");
    promptEl.value = ""; promptEl.style.height = "auto"; state.selectedFiles = []; renderAttachments(); renderAcPopup([]);
    setTimeout(() => loadRecords(true), 250);
  } catch (ex) {
    err.textContent = ex.message || "Send failed";
  } finally {
    sendBtn.disabled = promptEl.disabled = false; promptEl.focus();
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
    const d = parse(ev); if (d.session_id !== state.activeId) return;
    if (d.text) { state.streamText += d.text; renderTimeline(false); }
  });
  es.addEventListener("tool", (ev) => {
    const d = parse(ev);
    if (d.session_id === state.activeId) { state.sessionState = "tool"; renderStatusChip(); }
  });
  es.addEventListener("approval", (ev) => {
    const d = parse(ev);
    state.approvals = state.approvals.filter(a => !(a.session_id === d.session_id && a.call_id === d.call_id));
    state.approvals.push(d); renderApprovals(); renderSessions();
  });
  es.addEventListener("approval_resolved", (ev) => {
    const d = parse(ev);
    state.approvals = state.approvals.filter(a => !(a.session_id === d.session_id && a.call_id === d.call_id));
    renderApprovals(); renderSessions();
  });
  es.addEventListener("turn", (ev) => {
    const d = parse(ev);
    if (d.session_id === state.activeId) { state.streamText = ""; state.sessionState = d.status === "failed" ? "error" : "idle"; loadRecords(false); }
    loadSessions();
  });
  es.addEventListener("sessions", () => loadSessions());
  es.addEventListener("models", (ev) => { const d = parse(ev); if (Array.isArray(d.models)) { state.models = d.models; renderModels(); } });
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
