"use strict";
const $ = (s, r = document) => r.querySelector(s);
const esc = s => String(s ?? "").replace(/[&<>"']/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
const H = { "x-requested-with": "wecom-gateway" };
let ME = null, CFG = null;
const t = (ms) => ms ? new Date(ms).toLocaleString("zh-CN", { hour12: false }) : "-";

// lucide 风格线性图标（16px，1.5 描边，随文字着色）
const IC = {
  dash: '<rect x="3" y="3" width="7" height="9" rx="1.5"/><rect x="14" y="3" width="7" height="5" rx="1.5"/><rect x="14" y="12" width="7" height="9" rx="1.5"/><rect x="3" y="16" width="7" height="5" rx="1.5"/>',
  apps: '<rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><rect x="14" y="14" width="7" height="7" rx="1.5"/>',
  msg: '<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/>',
  inbox: '<path d="M22 12h-6l-2 3h-4l-2-3H2"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z"/>',
  send: '<path d="M22 2 11 13"/><path d="M22 2 15 22l-4-9-9-4z"/>',
  users: '<path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M22 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/>',
  audit: '<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6"/><path d="M16 13H8"/><path d="M16 17H8"/>',
  set: '<line x1="21" y1="4" x2="14" y2="4"/><line x1="10" y1="4" x2="3" y2="4"/><line x1="21" y1="12" x2="12" y2="12"/><line x1="8" y1="12" x2="3" y2="12"/><line x1="21" y1="20" x2="16" y2="20"/><line x1="12" y1="20" x2="3" y2="20"/><line x1="14" y1="2" x2="14" y2="6"/><line x1="8" y1="10" x2="8" y2="14"/><line x1="16" y1="18" x2="16" y2="22"/>',
  out: '<path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><path d="m16 17 5-5-5-5"/><line x1="21" y1="12" x2="9" y2="12"/>',
  menu: '<path d="M4 6h16"/><path d="M4 12h16"/><path d="M4 18h16"/>',
  x: '<path d="M18 6 6 18"/><path d="m6 6 12 12"/>',
  copy: '<rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>',
  back: '<path d="m12 19-7-7 7-7"/><path d="M19 12H5"/>',
  plus: '<path d="M12 5v14"/><path d="M5 12h14"/>',
  refresh: '<path d="M3 12a9 9 0 0 1 15-6.7L21 8"/><path d="M21 3v5h-5"/><path d="M21 12a9 9 0 0 1-15 6.7L3 16"/><path d="M3 21v-5h5"/>',
  warn: '<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3"/><path d="M12 9v4"/><path d="M12 17h.01"/>',
  term: '<path d="m4 17 6-6-6-6"/><line x1="12" y1="19" x2="20" y2="19"/>',
  key: '<circle cx="7.5" cy="15.5" r="5.5"/><path d="m21 2-9.6 9.6"/><path d="m15.5 7.5 3 3L22 7l-3-3"/>',
  hook: '<path d="M18 16.98h-5.99c-1.1 0-1.95.94-2.48 1.9A4 4 0 0 1 2 17c.01-.7.2-1.4.57-2"/><path d="m6 17 3.13-5.78c.53-.97.1-2.18-.5-3.1a4 4 0 1 1 6.89-4.06"/><path d="m12 6 3.13 5.73C15.66 12.7 16.9 13 18 13a4 4 0 0 1 0 8"/>',
};
const icon = n => `<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${IC[n] || ""}</svg>`;

// One fixed tip stays above cards and drawers without changing their layout.
const tip = (text, label = "说明") => text ? `<button type="button" class="help-tip" aria-label="${esc(label)}" data-tip="${esc(text)}"></button>` : "";
let tipTarget = null;
const tipBox = document.createElement("div");
tipBox.className = "help-bubble";
tipBox.id = "help-bubble";
tipBox.setAttribute("role", "tooltip");
tipBox.hidden = true;
document.body.append(tipBox);
function hideTip() {
  tipTarget?.removeAttribute("aria-describedby");
  tipTarget = null;
  tipBox.hidden = true;
}
function showTip(button) {
  if (tipTarget !== button) hideTip();
  tipTarget = button;
  tipBox.textContent = button.dataset.tip;
  button.setAttribute("aria-describedby", tipBox.id);
  tipBox.hidden = false;
  const r = button.getBoundingClientRect(), b = tipBox.getBoundingClientRect();
  const x = Math.max(8, Math.min(r.left, document.documentElement.clientWidth - b.width - 8));
  const y = r.bottom + b.height + 8 <= innerHeight ? r.bottom + 6 : Math.max(8, r.top - b.height - 6);
  tipBox.style.left = `${x}px`;
  tipBox.style.top = `${y}px`;
}
const tipButton = e => e.target.closest?.("[data-tip]");
document.addEventListener("pointerover", e => { if (e.pointerType === "mouse" && tipButton(e)) showTip(tipButton(e)); });
document.addEventListener("pointerout", e => { const button = tipButton(e); if (e.pointerType === "mouse" && button && button === tipTarget && !button.contains(e.relatedTarget) && !button.matches(":focus-visible")) hideTip(); });
document.addEventListener("focusin", e => { const button = tipButton(e); if (button?.matches(":focus-visible")) showTip(button); else if (tipTarget && tipTarget !== button) hideTip(); });
document.addEventListener("focusout", e => { if (tipButton(e) === tipTarget && tipTarget && !tipTarget.matches(":hover")) hideTip(); });
document.addEventListener("click", e => { const button = tipButton(e); if (button) showTip(button); else if (tipTarget) hideTip(); });
document.addEventListener("keydown", e => { if (e.key === "Escape" && tipTarget) { hideTip(); e.stopImmediatePropagation(); } }, true);
window.addEventListener("resize", hideTip);
window.addEventListener("scroll", hideTip, true);
window.addEventListener("hashchange", hideTip);

function toast(m) { const e = $("#toast"); e.textContent = m; e.classList.add("show"); clearTimeout(e._t); e._t = setTimeout(() => e.classList.remove("show"), 2600); }
async function api(path, opt = {}) {
  const o = { method: opt.method || "GET", headers: { ...H }, credentials: "same-origin" };
  if (opt.body !== undefined) { o.headers["content-type"] = "application/json"; o.body = JSON.stringify(opt.body); }
  const r = await fetch(path, o); const txt = await r.text(); let j = null; try { j = JSON.parse(txt) } catch { }
  if (r.status === 401 && ME) { ME = null; route(); }
  if (!r.ok) { const e = new Error(j?.error?.message || txt || r.status); e.body = j; throw e; }
  return j;
}
// 状态徽章：中文标签 + 语义色
const STATES = {
  active: ["ok", "正常"], sent: ["ok", "已送达"], done: ["ok", "完成"], processed: ["ok", "已处理"], delivered: ["ok", "已送达"],
  queued: ["info", "排队中"], sending: ["info", "发送中"], pending: ["info", "待处理"],
  unverified: ["warn", "未校验"], disabled: ["warn", "已停用"],
  connected: ["ok", "已连接"], connecting: ["info", "连接中"], auth_failed: ["bad", "凭据错误"], kicked: ["warn", "被踢下线"], stopped: ["warn", "已停止"],
  failed: ["bad", "失败"], rejected: ["bad", "已拒绝"], awaiting: ["warn", "待审批"], dead: ["bad", "已放弃"], invalid: ["bad", "凭据失效"],
};
const KIND = { app: "自建应用", robot: "群机器人", aibot: "智能机器人", kf: "微信客服" };
const pill = s => { const [c, l] = STATES[s] || ["", s]; return `<span class="badge ${c}">${esc(l)}</span>`; };
const stateName = s => (STATES[s] || ["", s])[1];
function copyBox(v) { return `<div class="copy" data-copy="${esc(v)}" title="点击复制"><span style="min-width:0">${esc(v)}</span>${icon("copy")}</div>`; }
document.addEventListener("click", e => { const c = e.target.closest("[data-copy]"); if (c) { navigator.clipboard?.writeText(c.dataset.copy); toast("已复制"); } });

// ---------- auth
async function boot() {
  CFG = await api("/auth/config");
  try { ME = await api("/auth/me"); } catch { ME = null; }
  route();
}
function loginView() {
  const q = new URLSearchParams(location.search).get("login_error");
  if (new URLSearchParams(location.search).get("login_pending")) return pendingView();
  const msgs = { rejected: "你的登录申请被拒绝了，请联系管理员", code_invalid: "扫码凭证已失效，请重新扫码", not_member: "该企业微信账号不是本企业成员", domain_mismatch: "回调域名与应用的可信域名不一致，请联系管理员检查企业微信登录配置", wecom_error: "企业微信登录失败，请稍后重试或联系管理员", wecom_taken: "这个企业微信已绑定了别的账号", wecom_disabled: "企业微信登录未启用", account_exists: "该邮箱已有本地账号，未自动绑定。请用密码登录，或联系管理员。", domain_not_allowed: "该邮箱域名不在允许列表", not_registered: "该账号未注册，且 SSO 自动建档已关闭", email_unverified: "IdP 未提供已验证的邮箱", user_disabled: "账号已被停用", idp_denied: "IdP 拒绝了登录", state_missing: "登录状态已过期，请重试", state_mismatch: "登录状态不匹配，请重试", bad_request: "登录请求无效" };
  $("#root").innerHTML = `<div class="login">
  <div class="brand"><span class="dot"></span><div style="text-align:left"><div class="name">WeNexus</div><div class="cap">企业微信推送 / 回调网关</div></div></div>
  <div class="card">
  ${q ? `<div class="notice">${icon("warn")}<div>${esc(msgs[q] || "登录失败：" + q)}</div></div>` : ""}
  ${CFG.wecom ? `<a class="btn pri block" id="wl" href="${esc(CFG.wecom.login_url)}">企业微信扫码登录</a>${CFG.wecom.approval ? '<div class="hint" style="margin-top:6px;text-align:center">首次登录需管理员审批</div>' : ""}` : ""}
  ${CFG.oidc ? `<a class="btn ${CFG.wecom ? "" : "pri "}block" style="${CFG.wecom ? "margin-top:10px" : ""}" href="${esc(CFG.oidc.login_url)}">使用 ${esc(CFG.oidc.name)} 登录</a>` : ""}
  ${CFG.local_login && (CFG.oidc || CFG.wecom) ? `<div class="or">或使用邮箱密码</div>` : ""}
  ${CFG.local_login ? `<form id="lf"><label>邮箱</label><input name="email" type="email" required autocomplete="username">
  <label>密码</label><input name="password" type="password" required minlength="10" autocomplete="current-password">
  <div class="err" id="le"></div><div class="row" style="margin-top:16px"><button class="pri" data-m="login">登录</button>
  ${CFG.registration ? `<button data-m="register" type="button" id="rg">${CFG.first_user ? "创建首个账号（superadmin）" : "注册"}</button>` : ""}</div></form>` : ""}
  </div><div class="foot">私有部署 · 数据保存在本机</div></div>`;
  const f = $("#lf"); if (!f) return;
  const go = async m => { try { await api("/auth/" + m, { method: "POST", body: { email: f.email.value, password: f.password.value } }); ME = await api("/auth/me"); route(); } catch (e) { $("#le").textContent = e.message; } };
  f.onsubmit = e => { e.preventDefault(); go("login"); };
  const rg = $("#rg"); if (rg) rg.onclick = () => go("register");
}

function pendingView() {
  $("#root").innerHTML = `<div class="login">
  <div class="brand"><span class="dot"></span><div style="text-align:left"><div class="name">WeNexus</div><div class="cap">企业微信推送 / 回调网关</div></div></div>
  <div class="card" id="pend"><h2 style="margin:0 0 8px">等待审批</h2><div class="hint" style="font-size:13px;line-height:1.6">你已通过企业微信验证身份，账号正在等待管理员批准。批准后会通过企业微信通知你，到时再扫码登录即可。</div>
  <div class="row" style="margin-top:18px"><a class="btn block" id="pback" href="/">返回登录页</a></div></div><div class="foot">私有部署 · 数据保存在本机</div></div>`;
}

// 手机上表格变卡片：给每个单元格补上列名；没有表头的表格走横排
function labelTables(root) {
  root.querySelectorAll("table:not(.kv)").forEach(tb => {
    const hs = [...tb.querySelectorAll("thead th")].map(h => h.textContent.trim());
    if (!hs.length) { tb.classList.add("nohead"); return; }
    tb.querySelectorAll("tbody tr").forEach(tr => [...tr.children].forEach((td, i) => { if (hs[i]) td.dataset.label = hs[i]; }));
  });
}

// ---------- layout
const PAGES = { "": ["概览", "dash", dash], messages: ["消息", "msg", messages], events: ["回调事件", "inbox", events], playground: ["发送测试", "send", playground], apps: ["应用", "apps", apps], setup: ["接入向导", "plus", setup], connect: ["调用地址", "term", connect], diagnose: ["排障", "warn", diagnose], users: ["用户", "users", users], audit: ["审计日志", "audit", audit], settings: ["设置", "set", settings] };
const NGRP = { "": "收发", apps: "配置", diagnose: "系统" };
const isAdm = () => ME && (ME.role === "owner" || ME.role === "superadmin");
const isSuper = () => ME && ME.role === "superadmin";
function route() {
  if (!ME) { api("/auth/config").then(c => { CFG = c; loginView(); }).catch(() => loginView()); return; }
  const k = (location.hash.slice(2).split("?")[0].split("/")[0]) || "";
  const [, , fn] = PAGES[k] || PAGES[""];
  $("#root").innerHTML = `<div class="shell"><header class="mtop"><button id="menu" aria-label="打开菜单">${icon("menu")}</button><span class="dot"></span><span class="ttl">${esc((PAGES[k] || PAGES[""])[0])}</span></header><div class="nbd" id="nbd"></div><nav><div class="brand"><span class="dot"></span><div><div class="name">WeNexus</div><div class="cap">企业微信网关</div></div></div>
  ${Object.entries(PAGES).filter(([p]) => p !== "connect" && (isAdm() || !["users", "audit"].includes(p))).map(([p, [n, ic]]) => `${NGRP[p] ? `<div class="ngrp">${NGRP[p]}</div>` : ""}<a href="#/${p}" class="${p === k ? "on" : ""}">${icon(ic)}${n}${p === "users" && ME.pending ? `<span class="badge warn" style="margin-left:auto" title="待审批">${ME.pending}</span>` : ""}</a>`).join("")}
  <div class="sp"></div><div class="me"><span class="av">${esc((ME.email || "?")[0].toUpperCase())}</span><span class="id"><span class="em">${esc(ME.email)}</span><br><span class="rl">${esc(ME.role)}</span></span><button class="icon-btn" id="lo" title="退出登录">${icon("out")}</button></div></nav><main id="main" class="enter"></main></div>`;
  const shell = $(".shell"); $("#menu").onclick = () => shell.classList.toggle("open"); $("#nbd").onclick = () => shell.classList.remove("open");
  $("#lo").onclick = async e => { e.preventDefault(); await api("/auth/logout", { method: "POST" }).catch(() => { }); ME = null; route(); };
  fn($("#main")).then(() => { labelTables($("#main")); tabify($("#main"), k); }).catch(e => $("#main").innerHTML = `<div class="notice">${icon("warn")}<div>${esc(e.message)}</div></div>`);
}

// 长页面按 <h2> 分区，用标签页一次只显示一组（纯前端，不改数据与接口）
const TABS = {
  settings: [["登录与安全", ["安全与登录"]], ["SSO", ["SSO"]], ["企业微信登录", ["企业微信登录"]], ["系统与告警", ["环境配置", "自检告警"]], ["账号与外观", ["账号", "外观"]]],
  app: [["概览", ["基本信息", "API Key"]], ["接入", ["回调 URL", "事件转发", "企业微信侧", "智能机器人设置", "会话"]], ["发送设置", ["发送设置"]], ["编辑与安全", ["编辑", "归属"]]]
};
const tabSel = {};
function tabify(m, k) {
  const kind = k === "settings" ? "settings" : (k === "apps" && m.querySelector(".crumb") ? "app" : null);
  if (!kind) return;
  const defs = TABS[kind], segs = []; let cur = null;
  for (const el of [...m.children]) {
    if (el.tagName === "H2") { const t = el.textContent; let i = defs.findIndex(d => d[1].some(x => t.startsWith(x))); if (i < 0) i = 0; cur = { i, els: [el] }; segs.push(cur); }
    else if (cur) cur.els.push(el);
  }
  const used = defs.map((d, i) => [d[0], i]).filter(([, i]) => segs.some(s => s.i === i));
  if (used.length < 2) return;
  const key = kind + (kind === "app" ? location.hash : "");
  let on = used.some(([, i]) => i === tabSel[key]) ? tabSel[key] : used[0][1];
  const bar = document.createElement("div"); bar.className = "seg"; bar.style.margin = "18px 0 4px";
  const first = segs[0].els[0];
  const draw = () => { segs.forEach(s => s.els.forEach(e => e.style.display = s.i === on ? "" : "none")); bar.querySelectorAll("button").forEach(b => b.classList.toggle("on", +b.dataset.t === on)); };
  bar.innerHTML = used.map(([l, i]) => `<button type="button" data-t="${i}">${l}</button>`).join("");
  bar.onclick = e => { const b = e.target.closest("button"); if (!b) return; on = +b.dataset.t; tabSel[key] = on; draw(); };
  m.insertBefore(bar, first); draw();
}
window.addEventListener("hashchange", () => ME && route());

// ---------- pages
const FLOW = [["sent", "已送达", "var(--ok)"], ["queued", "排队中", "var(--info)"], ["sending", "发送中", "var(--info)"], ["failed", "失败", "var(--bad)"], ["dead", "已放弃", "color-mix(in srgb,var(--bad) 55%,transparent)"]];
async function dash(m) {
  const [a, ms, ev] = await Promise.all([api("/admin/v1/apps"), api("/admin/v1/messages?limit=200"), api("/admin/v1/events?limit=200")]);
  const cnt = (l, f) => l.filter(f).length;
  const bad = a.apps.filter(x => x.status !== "active" && x.kind !== "robot" || x.status === "invalid");
  const counts = Object.fromEntries(FLOW.map(([s]) => [s, cnt(ms.messages, x => x.state === s)]));
  const total = Object.values(counts).reduce((x, y) => x + y, 0);
  const base = location.origin;
  const sa = isSuper() ? await api("/admin/v1/selfalert").catch(() => null) : null;
  const todo = [];
  if (isAdm() && ME.pending) todo.push(["#/users", `${ME.pending} 个用户等待审批`]);
  if (counts.failed + counts.dead) todo.push(["#/messages", `${counts.failed + counts.dead} 条消息失败或已放弃`]);
  if (sa && !sa.enabled) todo.push(["#/settings", "自检告警没开：网关出问题不会主动通知你"]);
  const todoHtml = todo.length ? `<div class="todo">${todo.map(([h, t]) => `<a href="${h}">${icon("warn")}<span>${esc(t)}</span></a>`).join("")}</div>` : "";
  const curl = `curl -X POST ${base}/v1/messages \\
  -H "Authorization: Bearer wk_live_你的Key" \\
  -H "Content-Type: application/json" \\
  -d '{"type":"text","to":["@all"],"content":"网关已接通"}'`;
  m.innerHTML = `<div class="phead"><div><h1>概览${tip("统计最近 200 条消息和回调。")}</h1></div></div>
  ${todoHtml}
  <div class="grid">
   <div class="card stat"><b>${a.apps.length}</b><span>应用</span></div>
   <div class="card stat ${bad.length ? "bad" : ""}"><b>${bad.length}</b><span>需要处理</span></div>
   <div class="card stat"><b>${counts.sent}</b><span>已送达</span></div>
   <div class="card stat ${counts.failed || counts.dead ? "bad" : ""}"><b>${counts.failed + counts.dead}</b><span>失败</span></div>
   <div class="card stat"><b>${counts.queued + counts.sending}</b><span>排队中</span></div>
   <div class="card stat"><b>${ev.events.length}</b><span>回调事件</span></div></div>
  ${total ? `<h2>消息状态分布</h2><div class="card flow"><div class="flowbar">${FLOW.map(([s, , c]) => counts[s] ? `<i style="width:${(counts[s] / total * 100).toFixed(1)}%;background:${c}" title="${stateName(s)} ${counts[s]}"></i>` : "").join("")}</div>
  <div class="flowlg">${FLOW.filter(([s]) => counts[s]).map(([s, l, c]) => `<span class="it"><span class="dot-s" style="background:${c}"></span>${l} <b>${counts[s]}</b></span>`).join("")}<span class="it" style="margin-left:auto;color:var(--mut)">共 <b>${total}</b> 条</span></div></div>` : ""}
  ${bad.length ? `<h2>需要处理</h2><div class="twrap needfix"><table><tbody>${bad.map(x => `<tr class="click" data-id="${x.id}"><td style="width:32px;color:var(--bad)">${icon("warn")}</td><td><b style="font-weight:500">${esc(x.name)}</b></td><td>${pill(x.status)}</td><td class="mono" style="color:var(--bad)">${esc(x.error_code || "")}</td><td style="text-align:right"><a href="#/apps/${x.id}">查看</a></td></tr>`).join("")}</tbody></table></div>` : ""}
  <h2>快速接入${tip("在应用详情里创建 API Key。用 Idempotency-Key 请求头防止重复发送。")}</h2><div class="term"><div class="term-head">${icon("term")}一条 curl，把消息推到微信<span class="acts"><button class="mini" data-copy="${esc(curl)}">复制</button></span></div><pre>${esc(curl)}</pre></div>

  <h2>最近失败</h2><div id="lastfail">${msgTable(ms.messages.filter(x => x.state === "failed" || x.state === "dead").slice(0, 8), "最近没有失败的消息")}</div>`;
  m.querySelectorAll(".needfix tr.click").forEach(r => r.onclick = () => location.hash = "#/apps/" + r.dataset.id);
  m.querySelectorAll("#lastfail tr.click").forEach(r => r.onclick = () => openMsg(r.dataset.id));
}
function msgTable(l, emptyText) {
  if (!l.length) return `<div class="empty">${icon("msg")}<div class="t">${esc(emptyText || "暂无消息")}</div></div>`;
  return `<div class="twrap"><table><thead><tr><th>时间</th><th>状态</th><th>类型</th><th>接收</th><th>内容 / 错误</th></tr></thead><tbody>${l.map(x => `<tr class="click" data-id="${x.id}"><td style="white-space:nowrap;color:var(--tx2);font-size:12.5px">${t(x.created_at)}</td><td>${pill(x.state)}</td><td style="color:var(--tx2)">${esc(x.type)}</td><td class="mono" style="font-size:12px">${esc([...(x.to || []), ...(x.to_party || []).map(p => "部门:" + p), ...(x.to_tag || []).map(p => "标签:" + p)].join(",") || "-")}</td><td>${x.error ? `<span style="color:var(--bad)">${esc(x.error.message || x.error.code)}</span><div class="hint">${esc(x.error.fix || "")}</div>` : esc((x.content || x.media_id || "").slice(0, 80))}</td></tr>`).join("")}</tbody></table></div>`;
}
async function openMsg(id) {
  const x = await api("/admin/v1/messages/" + id);
  drawer(`<h1>消息 ${pill(x.state)}</h1><div class="hint mono">${x.id}</div><pre>${esc(JSON.stringify(x, null, 2))}</pre>
  ${x.state === "failed" || x.state === "dead" ? `<button class="pri" id="rt">${icon("refresh")}重试</button>` : ""}`, d => { const b = $("#rt", d); if (b) b.onclick = async () => { await api(`/admin/v1/messages/${x.id}/retry`, { method: "POST" }); toast("已重新入队"); route(); }; });
}
async function messages(m) {
  const st = new URLSearchParams(location.hash.split("?")[1] || "").get("state") || "";
  const d = await api("/admin/v1/messages?limit=100" + (st ? "&state=" + st : ""));
  m.innerHTML = `<div class="phead"><div><h1>消息</h1></div><div class="acts"><span class="seg">${["", "queued", "sent", "failed"].map(s => `<a class="${s === st ? "on" : ""}" href="#/messages${s ? "?state=" + s : ""}">${s ? stateName(s) : "全部"}</a>`).join("")}</span></div></div>
  ${msgTable(d.messages, "还没有消息。到「发送测试」发一条试试")}`;
  m.querySelectorAll("tr.click").forEach(r => r.onclick = () => openMsg(r.dataset.id));
}
async function events(m) {
  const d = await api("/admin/v1/events?limit=100");
  m.innerHTML = `<div class="phead"><div><h1>回调事件</h1></div></div>
  ${d.events.length ? `<div class="twrap"><table><thead><tr><th>时间</th><th>类型</th><th>发送者</th><th>状态</th><th>摘要</th></tr></thead><tbody>${d.events.map((x, i) => `<tr class="click" data-i="${i}"><td style="white-space:nowrap;color:var(--tx2);font-size:12.5px">${t(x.received_at)}</td><td style="color:var(--tx2)">${esc(x.msg_type || x.type || "")}</td><td class="mono" style="font-size:12px">${esc(x.from || x.from_user || "")}</td><td>${pill(x.state)}</td><td>${esc((x.content || x.event || "").toString().slice(0, 60))}</td></tr>`).join("")}</tbody></table></div>` : `<div class="empty">${icon("inbox")}<div class="t">还没有回调事件</div><div class="h">给应用配置回调 URL 后，这里会出现企业微信推来的消息</div></div>`}`;
  m.querySelectorAll("tr.click").forEach(r => r.onclick = () => { const x = d.events[r.dataset.i]; drawer(`<h1>回调事件</h1><pre>${esc(JSON.stringify(x, null, 2))}</pre><button class="pri" id="rp">${icon("refresh")}重放到 Webhook</button>`, dr => $("#rp", dr).onclick = async () => { try { await api(`/admin/v1/events/${x.id}/replay`, { method: "POST" }); toast("已重放"); } catch (e) { toast(e.message) } }); });
}
let closeDrawer = null;
function drawer(html, after) {
  closeDrawer?.();
  const bd = document.createElement("div"); bd.className = "backdrop";
  const d = document.createElement("div"); d.className = "drawer"; d.innerHTML = `<button class="icon-btn x" id="x" title="关闭">${icon("x")}</button>` + html;
  const onkey = e => { if (e.key === "Escape") close(); };
  function close() { d.remove(); bd.remove(); document.removeEventListener("keydown", onkey); if (closeDrawer === close) closeDrawer = null; }
  bd.onclick = close; document.addEventListener("keydown", onkey);
  document.body.appendChild(bd); document.body.appendChild(d);
  closeDrawer = close;
  $("#x", d).onclick = close; after && after(d);
}

async function apps(m) {
  const id = location.hash.split("/")[2];
  if (id) return appDetail(m, id);
  const d = await api("/admin/v1/apps");
  m.innerHTML = `<div class="phead"><div><h1>应用</h1></div><div class="acts"><button class="pri" id="new">${icon("plus")}添加应用</button></div></div>
  ${d.apps.length ? `<div class="twrap"><table><thead><tr><th>名称</th><th>类型</th><th>状态</th><th>CorpID / Agent / BotID</th><th>回调</th></tr></thead><tbody>${d.apps.map(a => `<tr class="click" data-id="${a.id}"><td><b style="font-weight:500">${esc(a.name)}</b>${a.app_name ? `<div class="hint">${esc(a.app_name)}</div>` : ""}</td><td style="color:var(--tx2)">${KIND[a.kind] || "自建应用"}</td><td>${pill(a.enabled ? a.status : "disabled")}${a.error_code ? `<div class="hint mono">${esc(a.error_code)}</div>` : ""}</td><td class="mono" style="font-size:12px">${a.kind === "app" ? esc(a.corp_id || "-") + " / " + (a.agent_id || "-") : a.kind === "aibot" ? esc(a.aibot?.bot_id || "-") : "-"}</td><td>${a.kind === "aibot" ? (a.aibot.mode === "long_conn" ? pill(a.enabled ? a.aibot.conn_state || "connecting" : "disabled") : (a.callback.configured ? pill("active") : '<span class="hint">未配置</span>')) : a.kind === "robot" ? '<span class="hint">无</span>' : a.callback.configured ? pill("active") : '<span class="hint">未配置</span>'}</td></tr>`).join("")}</tbody></table></div>` : `<div class="empty">${icon("apps")}<div class="t">还没有应用</div><div class="h">添加一个企业微信自建应用、群机器人或智能机器人，就能开始推送</div></div>`}`;
  m.querySelectorAll("tr.click").forEach(r => r.onclick = () => location.hash = "#/apps/" + r.dataset.id);
  $("#new").onclick = () => drawer(`<h1>添加应用</h1><div class="seg" style="margin:10px 0 6px"><button class="on" data-k="app">自建应用</button><button data-k="robot">群机器人</button><button data-k="aibot">智能机器人</button><button data-k="kf">微信客服</button></div><form id="f"></form>`, dr => {
    const render = k => { $("#f", dr).innerHTML = k === "app" ? `<label>名称</label><input name="name" required><div class="two"><div><label>CorpID</label><input name="corp_id" required></div><div><label>AgentId</label><input name="agent_id" type="number" required></div></div>
      <label>Secret</label><input name="secret" type="password" required><label>回调 Token（可选）</label><input name="callback_token"><label>回调 EncodingAESKey（可选，43 位）</label><input name="callback_aes_key">
      <label>事件转发 Webhook URL（可选）</label><input name="event_webhook_url" placeholder="https://"><div class="hint" style="margin-top:8px">保存时会向企业微信校验凭据；IP 白名单需先加好。</div><div class="err" id="fe"></div><div style="margin-top:16px"><button class="pri">校验并保存</button></div>`
      : k === "kf" ? `<label>名称</label><input name="name" required><label>CorpID</label><input name="corp_id" required><label>微信客服 Secret</label><input name="secret" type="password" required autocomplete="off"><label>事件转发 Webhook URL（可选）</label><input name="event_webhook_url" placeholder="https://"><div class="hint" style="margin-top:8px">Secret 在企业微信后台 应用管理 → 微信客服 → API。保存后会生成回调 URL、Token 和 EncodingAESKey（只显示一次）。</div><div class="err" id="fe"></div><div style="margin-top:16px"><button class="pri">校验并保存</button></div>`
      : k === "aibot" ? `<label>名称</label><input name="name" required><div class="help-label"><label>接入方式</label>${tip("企业微信后台只能选择一种方式。同一 BotID 只能保持一个长连接；在别处连接会踢掉本连接。")}</div><select name="aibot_mode" id="am"><option value="long_conn">长连接（推荐，无需公网地址）</option><option value="url_cb">URL 回调（需要公网可访问）</option></select>
      <div id="am-lc"><div class="two"><div><div class="help-label"><label>BotID</label>${tip("在企业微信后台的智能机器人 → API 模式 → 长连接里复制 BotID 和 Secret。")}</div><input name="bot_id" autocomplete="off"></div><div><label>Secret</label><input name="secret" type="password" autocomplete="off"></div></div></div>
      <div id="am-cb" style="display:none" class="help-row">回调凭据${tip("保存后生成 URL、Token 和 EncodingAESKey，只显示一次。把三项填入企业微信后台的「URL 回调」。")}</div>

      <div class="help-label"><label>欢迎语</label>${tip("进入会话时发送，留空不回复。")}</div><input name="welcome_text" placeholder="可选">
      <div id="am-as" style="display:none"><div class="fcheck"><input type="checkbox" name="auto_stream"><div><div class="lb">自动开启流式回复${tip("每条新消息先开流，需要通过 API 填内容。到期自动结束；空流显示企业微信的默认文案。")}</div></div></div>
      <div class="help-label"><label>流式占位文案</label>${tip("开流时显示，留空则开启空流。")}</div><input name="stream_placeholder" placeholder="可选，例如：正在思考…"></div>
      <label>事件转发 Webhook URL（可选）</label><input name="event_webhook_url" placeholder="https://"><div class="err" id="fe"></div><div style="margin-top:16px"><button class="pri">保存</button></div>`
      : `<label>名称</label><input name="name" required><label>Webhook 地址</label><input name="webhook_url" required placeholder="https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=..."><div class="err" id="fe"></div><div style="margin-top:16px"><button class="pri">保存</button></div>`;
      const amSel = $("#am", dr); if (amSel) { const sw = () => { const lc = amSel.value === "long_conn"; $("#am-lc", dr).style.display = lc ? "" : "none"; $("#am-cb", dr).style.display = lc ? "none" : ""; $("#am-as", dr).style.display = lc ? "none" : ""; }; amSel.onchange = sw; sw(); }
      $("#f", dr).onsubmit = async e => { e.preventDefault(); const o = Object.fromEntries(new FormData(e.target)); for (const k in o) if (o[k] === "") delete o[k]; if (o.agent_id) o.agent_id = +o.agent_id; if (k === "robot") o.kind = "robot"; if (k === "kf") o.kind = "kf"; if (k === "aibot") { o.kind = "aibot"; o.auto_stream = !!e.target.auto_stream?.checked; if (o.aibot_mode === "url_cb") { delete o.secret; delete o.bot_id; } }
        const btn = e.target.querySelector("button.pri"); btn.disabled = true; if (k === "aibot" && o.aibot_mode === "long_conn") $("#fe", dr).textContent = "正在连接企业微信校验凭据…";
        try { const a = await api("/admin/v1/apps", { method: "POST", body: o }); if (a.callback_token) { dr.querySelector("form").outerHTML = `<div class="notice" style="border-color:color-mix(in srgb,var(--ok) 35%,transparent)">${icon("key")}<div style="width:100%"><div class="hint">以下三项只显示这一次，请立即填到企业微信后台：</div><label>回调 URL</label>${copyBox(a.callback.url)}<label>Token</label>${copyBox(a.callback_token)}<label>EncodingAESKey</label>${copyBox(a.callback_aes_key)}</div></div><div style="margin-top:16px"><a class="btn pri" href="#/apps/${a.id}" id="done">完成，打开应用</a></div>`; $("#done", dr).onclick = () => closeDrawer?.(); return; } closeDrawer?.(); if (a.connection_warning) toast("已保存，但还没连上：" + a.connection_warning); location.hash = "#/apps/" + a.id; } catch (er) { btn.disabled = false; $("#fe", dr).innerHTML = esc(er.message) + (er.body?.error?.detail?.reason ? `<div class="hint">企业微信返回：${esc(er.body.error.detail.reason)}</div>` : "") + (er.body?.error?.fix ? `<div class="hint">${esc(er.body.error.fix)}</div>` : ""); } };
      dr.querySelectorAll(".seg button").forEach(b => b.classList.toggle("on", b.dataset.k === k)); };
    dr.querySelectorAll(".seg button").forEach(b => b.onclick = () => render(b.dataset.k)); render("app");
  });
}
function ago(ms) { if (!ms) return "-"; const s = Math.max(0, Math.round((Date.now() - ms) / 1000)); return s < 60 ? s + " 秒前" : s < 3600 ? Math.round(s / 60) + " 分钟前" : s < 86400 ? Math.round(s / 3600) + " 小时前" : Math.round(s / 86400) + " 天前"; }
async function kfWire(m, a, id) {
  // the app-only cards do not apply to a kf channel
  for (const h of [...m.querySelectorAll("h2")]) if (h.textContent === "自定义菜单" || h.textContent === "企业微信侧") { h.nextElementSibling?.remove(); h.remove(); }
  const box = $("#kfb", m); if (!box) return;
  const base = `/admin/v1/apps/${id}/kf`;
  const draw = async () => {
    let st = null, acc = null, accErr = "";
    try { st = await api(base); } catch (er) { box.innerHTML = `<div class="err">${esc(er.message)}</div>`; return; }
    try { acc = await api(base + "/accounts"); } catch (er) { accErr = er.message + (er.body?.error?.fix ? "。" + er.body.error.fix : ""); }
    const list = acc?.account_list || [];
    box.innerHTML = `<div class="facts"><span><span class="k">48 小时内会话</span> <b>${st.open_sessions_48h}</b></span><span><span class="k">待投递</span> <b>${st.inbox_pending}</b></span><span><span class="k">发送限制</span> <b>每条客户消息可回 ${st.limits.replies_per_customer_message} 条，48 小时内</b></span></div>
    <h3 style="margin:14px 0 6px;font-size:14px">客服账号</h3>${accErr ? `<div class="err">${esc(accErr)}</div>` : list.length ? `<div class="twrap"><table><thead><tr><th>名称</th><th>open_kfid</th><th></th></tr></thead><tbody>${list.map(k => `<tr><td>${esc(k.name || "")}</td><td class="mono" style="font-size:12px">${esc(k.open_kfid)}</td><td><button data-cw="${esc(k.open_kfid)}">客服链接</button></td></tr>`).join("")}</tbody></table></div>` : '<div class="hint">还没有客服账号。用 POST /admin/v1/apps/{id}/kf/accounts 创建（name + 头像 media_ref）。</div>'}
    <div id="kfcw" style="margin-top:10px"></div>
    <h3 style="margin:14px 0 6px;font-size:14px">欢迎语</h3><div class="row"><input id="kfw" style="flex:1" placeholder="客户进入会话时自动回复，留空=不回复" value="${esc(st.welcome_text || "")}"><button id="kfws">保存</button><button id="kfpull">立即拉取消息</button></div><div class="hint" style="margin-top:6px">客户发消息后你有 48 小时、最多 5 条回复；超出时接口会明确报错。</div>`;
    box.querySelectorAll("[data-cw]").forEach(b => b.onclick = async () => { try { const r = await api(`${base}/accounts/${encodeURIComponent(b.dataset.cw)}/contact-way`, { method: "POST", body: {} }); $("#kfcw", box).innerHTML = copyBox(r.url); } catch (er) { toast(er.message); } });
    $("#kfws", box).onclick = async () => { try { await api(base + "/welcome", { method: "PUT", body: { text: $("#kfw", box).value } }); toast("已保存"); } catch (er) { toast(er.message); } };
    $("#kfpull", box).onclick = async () => { try { const r = await api(base + "/pull", { method: "POST" }); toast("新消息 " + r.new_messages + " 条"); draw(); } catch (er) { toast(er.message); } };
  };
  draw();
}
function aibotInfo(a) {
  const b = a.aibot, lc = b.mode === "long_conn";
  return `<h2>基本信息</h2><div class="card"><div class="facts"><span><span class="k">接入方式</span> <b>${lc ? "长连接" : "URL 回调"}</b></span>${b.bot_id ? `<span><span class="k">BotID</span> <b class="mono">${esc(b.bot_id)}</b></span>` : ""}
  ${lc ? `<span><span class="k">连接状态</span> ${pill(a.enabled ? b.conn_state || "connecting" : "disabled")}</span><span><span class="k">已连接</span> <b>${b.conn_state === "connected" ? ago(b.conn_since) : "-"}</b></span><span><span class="k">最近心跳</span> <b>${b.conn_state === "connected" ? ago(b.last_ping_at) : "-"}</b></span>` : `<span><span class="k">回调</span> ${a.callback.configured ? pill("active") : '<span class="hint">未配置</span>'}</span>`}</div>
  ${b.last_error && b.conn_state !== "connected" ? `<div class="notice" style="margin-top:12px">${icon("warn")}<div><div class="tt">${esc(b.conn_state === "auth_failed" ? "BotID 或 Secret 不对" : "最近一次错误")}</div><div class="hint">${esc(b.last_error)}</div></div></div>` : ""}</div>`;
}
function aibotBlock(a, chats) {
  const b = a.aibot, lc = b.mode === "long_conn";
  return `<h2>智能机器人设置</h2><div class="card"><form id="abf"><div class="two"><div><label>名称</label><input name="name" value="${esc(a.name)}"></div><div><label>事件转发 Webhook URL（留空=清除）</label><input name="event_webhook_url" value="${esc(a.event_webhook_url || "")}" placeholder="https://"></div></div>
  <div class="help-label"><label>接入方式</label>${tip("切换后也要在企业微信后台切换，原方式的配置会失效。")}</div><select name="aibot_mode"><option value="long_conn" ${lc ? "selected" : ""}>长连接</option><option value="url_cb" ${lc ? "" : "selected"}>URL 回调</option></select>

  ${lc ? `<div class="two"><div><label>BotID</label><input name="bot_id" value="${esc(b.bot_id || "")}"></div><div><label>轮换 Secret（留空=不改，改后立即重连）</label><input name="secret" type="password" autocomplete="off"></div></div>` : ""}
  <label>欢迎语（留空=不回复）</label><input name="welcome_text" value="${esc(b.welcome_text || "")}">
  ${lc ? "" : `<div class="fcheck"><input type="checkbox" name="sync_reply" ${a.aibot.sync_reply ? "checked" : ""}><div><div class="lb">同步回复${tip("需要事件转发 Webhook URL。网关最多等 4 秒，将响应中的 text / markdown / stream / template_card JSON 作为回复；失败时提示错误并重试。")}</div></div></div>`}
  ${lc ? "" : `<div class="fcheck"><input type="checkbox" name="auto_stream" ${b.auto_stream ? "checked" : ""}><div><div class="lb">自动开启流式回复${tip("每条新消息先开流，需要通过 API 填内容。到期自动结束；空流显示企业微信的默认文案。")}</div></div></div>
  <div class="help-label"><label>流式占位文案</label>${tip("开流时显示，留空则开启空流。")}</div><input name="stream_placeholder" value="${esc(b.stream_placeholder || "")}" placeholder="可选，例如：正在思考…">`}
  <div class="err" id="abe"></div><div style="margin-top:16px"><button class="pri">保存修改</button></div></form></div>
  ${lc ? "" : `<h2>回调 URL</h2><div class="card">${copyBox(a.callback.url)}<div class="hint" style="margin-top:8px">填到企业微信后台智能机器人的「接收消息 URL」，Token 和 EncodingAESKey 用创建时显示的那组。忘了可以重新生成（旧的立即失效）。</div><div id="cbout"></div><div class="row" style="margin-top:12px"><button id="rg">重新生成 Token / EncodingAESKey</button></div></div>`}
  <h2>会话${tip("仅在回复窗口内可主动推送。")}</h2>
  ${chats.length ? `<div class="twrap"><table><thead><tr><th>会话 ID</th><th>类型</th><th>最近消息</th><th>回复窗口</th></tr></thead><tbody>${chats.map(c => `<tr><td class="mono" style="font-size:12px">${esc(c.chat_id)}</td><td style="color:var(--tx2)">${c.chat_type === "group" ? "群聊" : "单聊"}</td><td style="color:var(--tx2);font-size:12.5px">${t(c.last_at)}</td><td>${c.reply_window_left_ms > 0 ? "剩 " + Math.round(c.reply_window_left_ms / 3600000) + " 小时" : '<span class="hint">已过期</span>'}</td></tr>`).join("")}</tbody></table></div>` : `<div class="empty">${icon("msg")}<div class="t">还没有会话</div><div class="h">用户给机器人发消息后，会话会出现在这里</div></div>`}`;
}
function aibotWire(m, a, id) {
  const f = $("#abf", m);
  f.onsubmit = async e => { e.preventDefault(); const o = {}; for (const el of f.elements) { if (!el.name) continue; if (el.type === "checkbox") o[el.name] = el.checked; else if (el.name === "secret") { if (el.value) o[el.name] = el.value; } else o[el.name] = el.value; }
    try { await api("/admin/v1/apps/" + id, { method: "PATCH", body: o }); toast("已保存"); route(); } catch (er) { $("#abe").innerHTML = esc(er.message) + (er.body?.error?.fix ? `<div class="hint">${esc(er.body.error.fix)}</div>` : ""); } };
  const rc = $("#rc", m); if (rc) rc.onclick = async () => { try { await api(`/admin/v1/apps/${id}/aibot/reconnect`, { method: "POST" }); toast("正在重连…"); setTimeout(route, 2500); } catch (er) { toast(er.message); } };
  const stt = $("#stt", m); if (stt) stt.onclick = async () => { try { const r = await api(`/admin/v1/apps/${id}/aibot/selftest`, { method: "POST" }); toast(r.get_verify && r.post_decrypt ? "回调自检通过" : "自检未通过：" + JSON.stringify(r)); } catch (er) { toast(er.message); } };
  const rg = $("#rg", m); if (rg) rg.onclick = async () => { if (!confirm("重新生成后，企业微信后台要同步更新 Token 和 EncodingAESKey，旧的立即失效。继续？")) return; try { const r = await api("/admin/v1/apps/" + id, { method: "PATCH", body: { regen_callback: true } }); $("#cbout", m).innerHTML = `<div class="notice" style="margin-top:12px;border-color:color-mix(in srgb,var(--ok) 35%,transparent)">${icon("key")}<div style="width:100%"><div class="hint">只显示这一次：</div><label>Token</label>${copyBox(r.callback_token)}<label>EncodingAESKey</label>${copyBox(r.callback_aes_key)}</div></div>`; } catch (er) { toast(er.message); } };
}
// 一次性密钥统一弹层：只显示这一次，关掉就看不到了
function showOnce(title, value) {
  const bd = document.createElement("div"); bd.className = "backdrop"; bd.style.cssText += ";display:flex;align-items:center;justify-content:center;padding:16px";
  bd.innerHTML = `<div class="card" style="max-width:520px;width:100%;background:var(--bg);box-shadow:0 12px 40px rgba(0,0,0,.5)"><h2 style="margin:0 0 8px">${esc(title)}</h2><div class="hint" style="margin-bottom:10px">只显示这一次，关闭后无法再查看。请现在复制保存。</div>${copyBox(value)}<div style="margin-top:14px"><button class="pri" type="button">我已保存</button></div></div>`;
  document.body.appendChild(bd); bd.querySelector("button").onclick = () => bd.remove();
}
let keyFlash = null;
async function appDetail(m, id) {
  const [a, keys, acfg] = await Promise.all([api("/admin/v1/apps/" + id), api(`/admin/v1/apps/${id}/keys`).catch(() => ({ keys: [] })), api(`/admin/v1/apps/${id}/config`).catch(() => ({}))]);
  const kf = keyFlash; keyFlash = null;
  const ownUsers = isSuper() ? (await api("/admin/v1/users").catch(() => ({ users: [] }))).users.filter(u => u.approval === "approved" && !u.disabled) : [];
  const ownerHtml = isSuper() ? `<h2>归属</h2><div class="card"><div class="two"><div><label>所属用户（超管可改）</label><select id="ownsel">${ownUsers.map(u => `<option value="${u.id}" ${u.id === a.owner_id ? "selected" : ""}>${esc(u.name || u.email)}（${esc(u.role)}）</option>`).join("")}${a.owner_id && !ownUsers.some(u => u.id === a.owner_id) ? `<option value="${esc(a.owner_id)}" selected>${esc(a.owner_id)}</option>` : ""}</select></div></div></div>` : "";
  const robot = a.kind === "robot", ab = a.kind === "aibot", isKf = a.kind === "kf";
  const chats = ab ? await api(`/admin/v1/apps/${id}/chats`).catch(() => ({ chats: [] })) : null;
  m.innerHTML = `<a class="crumb" href="#/apps">${icon("back")}应用</a>
  <div class="phead"><div><div class="tl"><h1>${esc(a.name)}</h1>${pill(!a.enabled ? "disabled" : ab && a.aibot.mode === "long_conn" ? a.aibot.conn_state || "connecting" : a.status)}</div><div class="sub mono" style="font-size:12px">${esc(a.id)}</div></div><div class="acts">
  ${robot || ab || isKf ? "" : `<button id="vf">${icon("refresh")}重新校验</button>`}${ab && a.aibot.mode === "long_conn" && a.enabled ? `<button id="rc">${icon("refresh")}重连</button>` : ""}${ab && a.aibot.mode === "url_cb" ? `<button id="stt">${icon("refresh")}回调自检</button>` : ""}<button id="tg">${a.enabled ? "停用" : "启用"}</button><button class="dng" id="del">删除</button></div></div>
  ${a.error_code ? `<div class="notice">${icon("warn")}<div><div class="tt">${esc(a.error_code)}</div><div class="hint">${a.error_code === "IP_NOT_TRUSTED" ? "服务器出口 IP 不在这个应用的企业可信 IP 里。去「设置」看当前出口 IP，加进企业微信后台该应用的「企业可信 IP」，恢复后自动消掉。" : "修复后点「重新校验」恢复。"}</div></div></div>` : ""}
  ${ab ? aibotInfo(a) : `<h2>基本信息</h2><div class="card"><div class="facts"><span><span class="k">CorpID</span> <b class="mono">${esc(a.corp_id)}</b></span>${robot || isKf ? "" : `<span><span class="k">AgentId</span> <b class="mono">${a.agent_id}</b></span><span><span class="k">可见范围</span> <b>${a.scope.users} 人 / ${a.scope.departments} 部门 / ${a.scope.tags} 标签</b></span><span><span class="k">上次校验</span> <b>${t(a.last_verified_at)}</b></span>`}</div></div>`}
  ${robot || ab || isKf ? "" : `<h2>编辑</h2><div class="card"><form id="ef"><div class="two"><div><label>名称</label><input name="name" value="${esc(a.name)}"></div><div><label>事件转发 Webhook URL（留空=清除）</label><input name="event_webhook_url" value="${esc(a.event_webhook_url || "")}" placeholder="https://"></div></div><div class="two"><div><label>回调 Token（留空=不改）</label><input name="callback_token" placeholder="${a.callback.configured ? "已设置，改动才填" : ""}"></div><div><label>回调 EncodingAESKey（留空=不改）</label><input name="callback_aes_key" placeholder="43 位"></div></div><div class="two"><div><label>轮换 Secret（留空=不改，会重新校验）</label><input name="secret" type="password" autocomplete="off"></div><div><label>事件转发签名密钥（留空=不改）</label><input name="event_webhook_secret" type="password" autocomplete="off"></div></div><div class="err" id="ee"></div><div style="margin-top:16px"><button class="pri">保存修改</button></div></form></div>
  ${ownerHtml}
  <h2>发送设置</h2><div class="card" id="scfg">${sendCfgForm(acfg)}</div>
  <h2>回调 URL</h2><div class="card">${copyBox(a.callback.url)}<div class="hint" style="margin-top:8px">${a.callback.configured ? "Token / AESKey 已配置" : "未配置 Token / EncodingAESKey，无法接收回调"}。把此 URL 填到应用「接收消息」里。</div></div>
  <h2>事件转发 Webhook</h2><div class="card">${a.event_webhook_url ? `<span class="mono" style="font-size:12px;word-break:break-all">${esc(a.event_webhook_url)}</span>` : '<span class="hint">未配置</span>'}</div>
  <h2>自定义菜单</h2><div class="card"><textarea id="mt" rows="7" spellcheck="false" placeholder='{"button":[{"type":"click","name":"示例","key":"demo"}]}' style="width:100%"></textarea><div class="err" id="me"></div><div class="row" style="margin-top:10px"><button class="pri" id="msv">保存菜单</button><button id="mld">查询当前菜单</button><button class="dng" id="mdl">删除菜单</button></div><pre id="mr" class="mono" style="white-space:pre-wrap;font-size:12px;margin-top:10px"></pre><div class="hint">菜单存在企业微信侧，保存立即生效；个人微信里通过「微信插件」也能看到。格式见企业微信「自定义菜单」文档。</div></div>
  <h2>企业微信侧</h2><div class="card"><div class="row"><button id="wget">查看真实配置</button><button id="wset">把名称同步过去</button><button id="wips">回调来源 IP</button></div><div id="wout" style="margin-top:10px"></div><div class="hint" style="margin-top:8px">真实配置 = agent/get + agent/list；名称同步 = agent/set（用上面编辑框里的名称）；回调来源 IP 用于校验 /cb 请求的 X-Forwarded-For</div></div>`}
  ${ab ? aibotBlock(a, chats.chats) : ""}
  ${isKf ? '<h2>微信客服</h2><div class="card" id="kfb"><div class="hint">加载中…</div></div>' : ""}
  <h2>API Key</h2><div class="card"><div class="row"><input id="kn" placeholder="名称（可选）" style="width:160px"><input id="kr" type="number" value="60" min="1" title="每分钟限速" style="width:96px"><input id="kd" type="number" placeholder="有效天数" min="1" style="width:110px"><input id="kip" placeholder="来源 IP 白名单（可选，逗号分隔，支持 CIDR）" style="width:300px"><button class="pri" id="nk">${icon("key")}创建 Key</button></div><div class="hint" style="margin-top:8px">名称 / 每分钟限速 / 有效天数（留空=不过期） / 来源 IP 白名单（留空=不限；经反代时按 X-Forwarded-For 判断）</div><div id="nkout">${kf ? `<div class="notice" style="border-color:color-mix(in srgb,var(--ok) 35%,transparent);background:color-mix(in srgb,var(--ok) 8%,transparent)">${icon("key")}<div style="width:100%"><div class="hint">只显示这一次，请立即保存：</div>${copyBox(kf)}</div></div>` : ""}</div>
  ${keys.keys?.filter(k=>!k.revoked_at).length ? `<div class="twrap" style="margin-top:12px"><table><thead><tr><th>前缀</th><th class="num">限速/分</th><th>来源 IP</th><th>创建</th><th></th></tr></thead><tbody>${keys.keys.filter(k=>!k.revoked_at).map(k => `<tr><td class="mono">${esc(k.prefix || k.id)}</td><td class="num">${k.rate_limit_per_min ?? "-"}</td><td class="mono" style="font-size:12px">${esc(k.allowed_ips || "不限")}</td><td style="color:var(--tx2);font-size:12.5px">${t(k.created_at)}</td><td style="text-align:right"><button class="dng mini" data-rv="${k.id}">吊销</button></td></tr>`).join("")}</tbody></table></div>` : '<div class="hint" style="margin-top:12px">暂无 Key</div>'}</div>`;
  const mApi = "/admin/v1/apps/" + id + "/menu";
  const mErr = e => { const el = $("#me"); if (el) el.innerHTML = esc(e.message || String(e)) + (e.body?.error?.fix ? `<div class="hint">${esc(e.body.error.fix)}</div>` : ""); };
  const mnuLoad = $("#mld"); if (mnuLoad) mnuLoad.onclick = async e => { e.preventDefault(); try { const v = await api(mApi); $("#mr").textContent = JSON.stringify(v, null, 2); const b = v.menu?.button || v.button; if (b) $("#mt").value = JSON.stringify({ button: b }, null, 2); } catch (er) { mErr(er); } };
  const mnuSave = $("#msv"); if (mnuSave) mnuSave.onclick = async e => { e.preventDefault(); let v; try { v = JSON.parse($("#mt").value); } catch { mErr({ message: "JSON 格式错误" }); return; } try { await api(mApi, { method: "PUT", body: v }); toast("菜单已保存"); } catch (er) { mErr(er); } };
  const mnuDel = $("#mdl"); if (mnuDel) mnuDel.onclick = async e => { e.preventDefault(); if (!confirm("删除该应用的自定义菜单？")) return; try { await api(mApi, { method: "DELETE" }); $("#mt").value = ""; $("#mr").textContent = ""; toast("菜单已删除"); } catch (er) { mErr(er); } };
  const efm = $("#ef"); if (efm) efm.onsubmit = async e => { e.preventDefault(); const o = {}; for (const el of e.target.elements) { if (!el.name) continue; if (el.name === "secret" || el.name === "callback_aes_key" || el.name === "event_webhook_secret") { if (el.value) o[el.name] = el.value; } else if (el.name === "callback_token" && !el.value && a.callback.configured && !el.dataset.t) { el.dataset.t = ""; } else o[el.name] = el.value; }
    if (!$("#ef").callback_token?.value) delete o.callback_token;
    try { const r = await api("/admin/v1/apps/" + id, { method: "PATCH", body: o }); if (r.event_webhook_secret) showOnce("事件转发签名密钥", r.event_webhook_secret); toast("已保存"); route(); } catch (er) { $("#ee").innerHTML = esc(er.message) + (er.body?.error?.fix ? `<div class="hint">${esc(er.body.error.fix)}</div>` : ""); } };
  wireSendCfg(m, id, acfg);
  const os = $("#ownsel", m); if (os) os.onchange = async () => { try { await api("/admin/v1/apps/" + id, { method: "PATCH", body: { owner_id: os.value } }); toast("归属已改"); route(); } catch (er) { toast(er.message); } };
  $("#tg").onclick = async () => { await api("/admin/v1/apps/" + id, { method: "PATCH", body: { enabled: !a.enabled } }); route(); };
  $("#del").onclick = async () => { if (confirm("删除应用及其全部数据？")) { await api("/admin/v1/apps/" + id, { method: "DELETE" }); location.hash = "#/apps"; } };
  const vf = $("#vf"); if (vf) vf.onclick = async () => { try { await api(`/admin/v1/apps/${id}/verify`, { method: "POST" }); toast("校验通过"); route(); } catch (e) { toast(e.message); } };
  const wout = $("#wout");
  const showJson = (x) => { wout.innerHTML = `<pre class="mono" style="font-size:12px;white-space:pre-wrap">${esc(JSON.stringify(x, null, 2))}</pre>`; };
  const wg = $("#wget"); if (wg) wg.onclick = async () => { wout.innerHTML = '<span class="hint">读取中…</span>'; try { const r = await api(`/admin/v1/apps/${id}/wecom-agent`); showJson(r); } catch (e) { wout.innerHTML = `<span class="err">${esc(e.message)}</span>`; } };
  const ws2 = $("#wset"); if (ws2) ws2.onclick = async () => { const nm = $("#ef")?.elements?.name?.value || a.name; try { await api(`/admin/v1/apps/${id}/wecom-set`, { method: "POST", body: { name: nm } }); toast("已同步到企业微信"); } catch (e) { toast(e.message); } };
  const wi = $("#wips"); if (wi) wi.onclick = async () => { wout.innerHTML = '<span class="hint">读取中…</span>'; try { const r = await api(`/admin/v1/apps/${id}/wecom-ips`); showJson(r); } catch (e) { wout.innerHTML = `<span class="err">${esc(e.message)}</span>`; } };
  if (ab) aibotWire(m, a, id);
  if (isKf) kfWire(m, a, id);
  $("#nk").onclick = async () => { const k = await api(`/admin/v1/apps/${id}/keys`, { method: "POST", body: { name: $("#kn").value || "key", rate_limit_per_min: +$("#kr").value || 60, expires_in_days: +$("#kd").value || null, allowed_ips: $("#kip").value || null } }); keyFlash = k.key; route(); };
  m.querySelectorAll("[data-rv]").forEach(b => b.onclick = async () => { await api("/admin/v1/keys/" + b.dataset.rv, { method: "DELETE" }); route(); });
}


// ---------- 发送设置表单（模板 / 分组 / 静默时段 / 默认收件人）；高级 JSON 保留为折叠项
const csv = v => (v || []).join(", "), unc = v => String(v || "").split(/[,，\s]+/).map(x => x.trim()).filter(Boolean);
function tplRow(n = "", t = {}) { return `<div class="cfrow" data-k="tpl"><div class="two"><div><label>模板名</label><input class="tn" value="${esc(n)}" placeholder="如 告警"></div><div><label>类型</label><select class="tt">${["text", "markdown"].map(x => `<option ${(t.type || "text") === x ? "selected" : ""}>${x}</option>`).join("")}</select></div></div><label>内容（用 {{变量}} 占位，发送时带 template + vars）</label><textarea class="tc" rows="3" style="width:100%">${esc(t.content || "")}</textarea><div style="margin-top:6px"><button type="button" class="mini rm">删除</button></div></div>`; }
function grpRow(n = "", g = {}) { return `<div class="cfrow" data-k="grp"><div class="two"><div><label>分组名</label><input class="gn" value="${esc(n)}" placeholder="如 运维"></div><div><label>成员 userid（逗号分隔）</label><input class="gt" value="${esc(csv(g.to))}"></div></div><div class="two"><div><label>部门 ID（可选）</label><input class="gp" value="${esc(csv(g.to_party))}"></div><div><label>标签 ID（可选）</label><input class="gg" value="${esc(csv(g.to_tag))}"></div></div><div style="margin-top:6px"><button type="button" class="mini rm">删除</button></div></div>`; }
function sendCfgForm(c) {
  const q = c.quiet || {}, tp = c.templates || {}, gp = c.groups || {};
  return `
  <div class="fcheck"><input type="checkbox" id="qon" ${c.quiet ? "checked" : ""}><div><div class="lb">静默时段${tip("期间的消息推迟到结束时发出；请求里带 urgent=true 可绕过。")}</div></div></div>
  <div class="two" style="margin-top:8px"><div><label>开始</label><input type="time" id="qs" value="${esc(q.start || "23:00")}"></div><div><label>结束</label><input type="time" id="qe" value="${esc(q.end || "07:00")}"></div></div>
  <div style="margin-top:8px"><label>时区偏移（分钟，北京时间 = 480）</label><input type="number" id="qo" value="${q.utc_offset_min ?? 480}" style="width:140px"></div>
  <div style="margin-top:16px"><label>默认收件人（Server酱 / Bark 入口没带 to 时使用，逗号分隔 userid）</label><input id="cdt" value="${esc(csv(c.default_to))}"></div>
  <h3 class="cfh">消息模板</h3><div id="tpls">${Object.entries(tp).map(([n, t]) => tplRow(n, t)).join("")}</div><button type="button" class="mini" id="addt">+ 添加模板</button>
  <h3 class="cfh">收件人分组</h3><div id="grps">${Object.entries(gp).map(([n, g]) => grpRow(n, g)).join("")}</div><button type="button" class="mini" id="addg">+ 添加分组</button>
  <div class="err" id="acfge"></div><div style="margin-top:14px"><button class="pri" id="acfgs">保存发送设置</button></div>
  <details style="margin-top:14px"><summary class="hint" style="cursor:pointer">高级：查看当前配置 JSON（只读）</summary><pre class="mono" style="font-size:12px;white-space:pre-wrap">${esc(JSON.stringify(c, null, 2))}</pre></details>`;
}
function wireSendCfg(m, id, orig) {
  const root = $("#scfg", m); if (!root) return;
  const hook = () => root.querySelectorAll(".rm").forEach(b => b.onclick = () => b.closest(".cfrow").remove());
  hook();
  $("#addt", root).onclick = () => { $("#tpls", root).insertAdjacentHTML("beforeend", tplRow()); hook(); };
  $("#addg", root).onclick = () => { $("#grps", root).insertAdjacentHTML("beforeend", grpRow()); hook(); };
  $("#acfgs", root).onclick = async () => {
    const err = $("#acfge", root), b = { ...orig };
    const tpls = {}, grps = {};
    for (const r of root.querySelectorAll('[data-k="tpl"]')) { const n = $(".tn", r).value.trim(); if (!n) continue; if (tpls[n]) { err.textContent = "模板名重复：" + n; return; } tpls[n] = { ...(orig.templates?.[n] || {}), type: $(".tt", r).value, content: $(".tc", r).value }; }
    for (const r of root.querySelectorAll('[data-k="grp"]')) { const n = $(".gn", r).value.trim(); if (!n) continue; if (grps[n]) { err.textContent = "分组名重复：" + n; return; } const g = { ...(orig.groups?.[n] || {}), to: unc($(".gt", r).value), to_party: unc($(".gp", r).value), to_tag: unc($(".gg", r).value) }; for (const k of ["to_party", "to_tag"]) if (!g[k].length) delete g[k]; grps[n] = g; }
    b.templates = tpls; b.groups = grps; b.default_to = unc($("#cdt", root).value);
    if ($("#qon", root).checked) b.quiet = { ...(orig.quiet || {}), start: $("#qs", root).value, end: $("#qe", root).value, utc_offset_min: +$("#qo", root).value || 0 }; else b.quiet = null;
    try { await api(`/admin/v1/apps/${id}/config`, { method: "PUT", body: b }); err.textContent = ""; toast("发送设置已保存"); route(); } catch (e) { err.innerHTML = esc(e.message) + (e.body?.error?.fix ? `<div class="hint">${esc(e.body.error.fix)}</div>` : ""); }
  };
}


// ---------- 调用地址：选来源，填 Key，得到可复制的地址
const WIZ = [
  ["alertmanager", "Alertmanager", (b, k, t) => ({ url: `${b}/hook/alertmanager?key=${k}&to=${t}`, note: "Alertmanager 配置里加一个 webhook_configs：url 填上面的地址，send_resolved: true 可以收到恢复通知。相同告警 5 分钟内会合并，加 &dedup=0 关闭。" })],
  ["grafana", "Grafana", (b, k, t) => ({ url: `${b}/hook/grafana?key=${k}&to=${t}`, note: "Grafana → Alerting → Contact points → 新建，类型选 Webhook，URL 填上面的地址，方法 POST。" })],
  ["uptimekuma", "Uptime Kuma", (b, k, t) => ({ url: `${b}/hook/uptimekuma?key=${k}&to=${t}`, note: "Uptime Kuma → 通知 → 设置通知，类型选 Webhook，Post URL 填上面的地址，内容类型选 application/json（预设）。" })],
  ["emby", "Emby / Jellyfin", (b, k, t) => ({ url: `${b}/hook/emby?key=${k}&to=${t}`, note: "Emby：设置 → 通知 → Webhooks；Jellyfin 需要装 Webhook 插件，选 Generic 目的地。URL 填上面的地址。" })],
  ["sct", "Server酱", (b, k, t) => ({ url: `${b}/sct/${k}`, note: "把原来的 https://sctapi.ftqq.com/<SendKey>.send 换成上面的地址即可，参数 title 必填，desp 可选。收件人默认用「应用 → 发送设置」里的默认收件人。" })],
  ["bark", "Bark", (b, k, t) => ({ url: `${b}/bark/${k}`, note: "Bark 客户端或脚本里，把服务器地址改成上面这条；之后 /标题/内容 的写法照常用。收件人用默认收件人。" })],
  ["curl", "自定义 curl", (b, k, t) => ({ url: `curl -X POST ${b}/v1/messages \\\n  -H "Authorization: Bearer ${k}" \\\n  -H "Content-Type: application/json" \\\n  -d '{"type":"text","to":["${t}"],"content":"网关已接通"}'`, note: "最简单的单行写法：GET/POST " + b + "/send?key=Key&to=@all&text=内容。加 Idempotency-Key 头可防重复。" })],
];
async function connect(m) { location.replace("#/setup"); }
async function connectLegacy(m) {
  const base = location.origin;
  m.innerHTML = `<div class="phead"><div><h1>调用地址</h1></div></div>
  <div class="card"><div class="two"><div><div class="help-label"><label>API Key</label>${tip("在应用详情里创建；只显示一次。本页仅在浏览器内拼接地址。")}</div><input id="wk" placeholder="wk_live_…" autocomplete="off"></div><div><label>收件人（userid，@all 表示全员）</label><input id="wt" value="@all"></div></div>
  </div>
  <div class="seg" id="wsrc" style="margin:16px 0 10px">${WIZ.map(([id, n], i) => `<button type="button" data-i="${i}" class="${i ? "" : "on"}">${esc(n)}</button>`).join("")}</div>
  <div id="wout"></div>`;
  let cur = 0;
  const draw = () => {
    const k = $("#wk", m).value.trim() || "wk_live_你的Key", t = encodeURIComponent($("#wt", m).value.trim() || "@all").replace("%40", "@");
    const r = WIZ[cur][2](base, k, cur === 6 ? $("#wt", m).value.trim() || "@all" : t);
    $("#wout", m).innerHTML = `<div class="card">${cur === 6 ? `<div class="term"><div class="term-head">${icon("term")}curl<span class="acts"><button class="mini" data-copy="${esc(r.url)}">复制</button></span></div><pre>${esc(r.url)}</pre></div>` : `<label>${cur >= 4 ? "兼容地址" : "Webhook 地址"}</label>${copyBox(r.url)}`}<div class="hint" style="margin-top:10px;line-height:1.6">${esc(r.note)}</div></div>`;
  };
  $("#wsrc", m).onclick = e => { const b = e.target.closest("button"); if (!b) return; cur = +b.dataset.i; m.querySelectorAll("#wsrc button").forEach(x => x.classList.toggle("on", x === b)); draw(); };
  $("#wk", m).oninput = draw; $("#wt", m).oninput = draw; draw();
}

const LV = { ok: ["正常", "var(--ok)"], info: ["提示", "var(--info)"], warn: ["注意", "var(--warn, #c80)"], bad: ["有问题", "var(--bad)"] };
async function diagnose(m) {
  const d = await api("/admin/v1/diagnose");
  const row = c => { const [n, col] = LV[c.level] || LV.info; return `<tr><td style="white-space:nowrap;color:${col};font-weight:600">${n}</td><td><div>${esc(c.title)}</div>${c.detail ? `<div class="hint">${esc(c.detail)}</div>` : ""}${c.fix ? `<div class="hint" style="color:var(--tx)">怎么办：${esc(c.fix)}</div>` : ""}</td></tr>`; };
  const card = (title, sub, lv, cs, link) => `<h2>${link ? `<a href="${link}">${esc(title)}</a>` : esc(title)} <span class="hint" style="font-weight:400">${esc(sub)}</span></h2><div class="card"><div class="twrap"><table><tbody>${cs.map(row).join("")}</tbody></table></div></div>`;
  const order = { bad: 0, warn: 1, ok: 2 };
  const apps2 = [...d.apps].sort((x, y) => (order[x.level] ?? 3) - (order[y.level] ?? 3));
  m.innerHTML = `<div class="phead"><div><h1>排障${tip("只读本地数据，不调用企业微信。发送统计为最近 24 小时。")}</h1></div><div><button id="rf">重新检查</button></div></div>
  ${card("网关", "", "", d.global)}
  ${apps2.length ? apps2.map(a => card(a.name, KIND[a.kind] || a.kind, a.level, a.checks, "#/apps/" + a.id)).join("") : '<div class="empty"><div class="t">还没有应用</div></div>'}`;
  $("#rf").onclick = () => route();
}

const PG_TYPES = {
  app: ["text", "markdown", "textcard", "news", "mpnews", "miniprogram_notice", "template_card", "image", "voice", "video", "file"],
  robot: ["text", "markdown", "markdown_v2", "image", "news", "file", "voice", "template_card"],
  aibot_long_conn: ["markdown", "template_card", "image", "file", "voice", "video"],
  aibot_url_cb: ["markdown", "template_card"],
};
const PG_DATA = {
  news: '{"articles":[{"title":"标题","description":"描述","url":"https://example.com","picurl":"https://example.com/a.png"}]}',
  mpnews: '{"articles":[{"title":"标题","thumb_media_id":"med_xxx","content":"正文 HTML"}]}',
  miniprogram_notice: '{"appid":"wx1234567890","title":"标题","content_item":[{"key":"项目","value":"内容"}]}',
  template_card: '{"card_type":"text_notice","main_title":{"title":"标题"},"card_action":{"type":1,"url":"https://example.com"}}',
};
const PG_MEDIA = ["image", "voice", "video", "file"];
async function playground(m) {
  const d = await api("/admin/v1/apps");
  if (!d.apps.length) { m.innerHTML = `<div class="phead"><div><h1>发送测试</h1></div></div><div class="empty">${icon("send")}<div class="t">还没有应用</div><div class="h">先到「应用」添加一个，再回来发送测试</div><div class="acts"><a class="btn pri" href="#/apps">去添加应用</a></div></div>`; return; }
  m.innerHTML = `<div class="phead"><div><h1>发送测试</h1></div></div>
  <div class="pgrid" style="display:grid;grid-template-columns:minmax(0,5fr) minmax(0,4fr);gap:16px;align-items:start">
  <div class="card"><form id="f"><div class="two"><div><label>应用</label><select name="app">${d.apps.map(a => `<option value="${a.id}">${esc(a.name)}（${KIND[a.kind] || a.kind}）</option>`).join("")}</select></div>
  <div><label>类型</label><select name="type"></select></div></div><div id="pf"></div>
  <div class="err" id="fe"></div><div style="margin-top:16px"><button class="pri">${icon("send")}发送</button></div></form></div>
  <div id="out"><div class="empty">${icon("term")}<div class="t">结果会显示在这里</div><div class="h">发送后能看到投递状态和返回详情</div></div></div></div>`;
  const f = $("#f"), appOf = () => d.apps.find(a => a.id === f.app.value);
  const kindKey = a => a.kind === "aibot" ? "aibot_" + a.aibot.mode : a.kind;
  const fields = () => {
    const a = appOf(), t = f.type.value; let h = "";
    if (a.kind === "app") h += `<label>接收人 userid（逗号分隔，@all 为全员）</label><input name="to" value="@all">`;
    if (a.kind === "aibot") h += `<div class="two"><div><label>回复哪条入站事件（event id）${a.aibot.mode === "url_cb" ? "，必填" : "，留空=主动推送"}</label><input name="reply_to" placeholder="evt_…（在「回调事件」里复制 id）"></div>${a.aibot.mode === "long_conn" ? `<div><label>主动推送的会话 ID</label><input name="chat_id" placeholder="单聊填 userid，群聊填 chatid"></div>` : "<div></div>"}</div>${a.aibot.mode === "long_conn" ? `<label>会话类型（主动推送用）</label><select name="chat_type"><option value="single">单聊</option><option value="group">群聊</option></select>` : ""}`;
    if (t === "textcard") h += `<label>标题</label><input name="title" required><label>描述</label><textarea name="description" rows="3" required></textarea><div class="two"><div><label>跳转链接</label><input name="url" required placeholder="https://"></div><div><label>按钮文字（可选）</label><input name="btntxt"></div></div>`;
    else if (PG_DATA[t]) h += `<label>消息体 JSON（企业微信 ${t} 字段原样）</label><textarea name="data" rows="8" class="mono" style="font-size:12px">${esc(PG_DATA[t])}</textarea>`;
    else if (PG_MEDIA.includes(t)) h += `<label>选择文件（先上传到网关，再发送）</label><input type="file" name="file" required>`;
    else h += `<label>内容</label><textarea name="content" rows="5" required></textarea>`;
    if (a.kind === "robot" && t === "text") h += `<div class="two"><div><label>@ 的 userid（逗号分隔，@all 为全员）</label><input name="mentioned_list"></div><div><label>@ 的手机号（逗号分隔）</label><input name="mentioned_mobile_list"></div></div>`;
    $("#pf").innerHTML = h;
  };
  const types = () => { const a = appOf(); f.type.innerHTML = PG_TYPES[kindKey(a)].map(x => `<option>${x}</option>`).join(""); fields(); };
  f.app.onchange = types; f.type.onchange = fields; types();
  const list = v => (v || "").split(",").map(s => s.trim()).filter(Boolean);
  f.onsubmit = async e => { e.preventDefault(); const a = appOf(), t = f.type.value, g = n => f.elements[n]; const btn = f.querySelector("button.pri"); btn.disabled = true;
    try {
      const body = { type: t };
      if (g("to")) body.to = list(g("to").value);
      if (g("reply_to") && g("reply_to").value.trim()) body.reply_to = g("reply_to").value.trim();
      if (g("chat_id") && g("chat_id").value.trim()) { body.chat_id = g("chat_id").value.trim(); body.chat_type = g("chat_type").value; }
      for (const n of ["title", "description", "url", "btntxt", "content"]) if (g(n) && g(n).value) body[n] = g(n).value;
      if (g("data")) { try { body.data = JSON.parse(g("data").value); } catch { throw new Error("消息体 JSON 格式不对"); } }
      if (g("mentioned_list") && g("mentioned_list").value) body.mentioned_list = list(g("mentioned_list").value);
      if (g("mentioned_mobile_list") && g("mentioned_mobile_list").value) body.mentioned_mobile_list = list(g("mentioned_mobile_list").value);
      if (g("file")) { const fd = new FormData(); fd.append("file", g("file").files[0]); fd.append("type", t);
        const r = await fetch(`/admin/v1/apps/${a.id}/media`, { method: "POST", body: fd, credentials: "same-origin", headers: { ...H } }); const j = await r.json().catch(() => null); if (!r.ok) throw new Error(j?.error?.message || "上传失败"); body.media_id = j.id; }
      const x = await api(`/admin/v1/apps/${a.id}/send?wait=8`, { method: "POST", body });
      $("#fe").textContent = ""; $("#out").innerHTML = `<div class="card"><div class="row" style="margin-bottom:6px"><b style="font-size:14px">结果</b>${pill(x.state)}</div><pre style="margin:0">${esc(JSON.stringify(x, null, 2))}</pre></div>`;
    } catch (er) { $("#fe").innerHTML = esc(er.message) + (er.body?.error?.fix ? `<div class="hint">${esc(er.body.error.fix)}</div>` : ""); } finally { btn.disabled = false; } };
}
async function settings(m) {
  const own = isAdm();
  let S = null, Y = null, O = null, W = null;
  if (own) [S, Y, O] = await Promise.all([api("/admin/v1/settings"), api("/admin/v1/system"), api("/admin/v1/oidc")]);
  if (isSuper()) W = await api("/admin/v1/wecom-login");
  let MB = [];
  if (W?.config?.enabled) MB = (await api("/admin/v1/wecom-login/binding").catch(() => ({ bound: [] }))).bound;
  let SA = null, SAapps = [];
  if (isSuper()) { SA = await api("/admin/v1/selfalert").catch(() => null); SAapps = (await api("/admin/v1/apps").catch(() => ({ apps: [] }))).apps.filter(a => a.kind !== "aibot"); }
  const s = S?.settings;
  const num = (k, l, h, lo, hi) => `<div><div class="help-label"><label>${l}</label>${tip(`${h}。范围 ${lo} 至 ${hi}。`, l + "说明")}</div><input type="number" name="${k}" min="${lo}" max="${hi}" value="${s[k]}"></div>`;
  const chk = (k, l, h, dis) => `<div class="fcheck"><input type="checkbox" name="${k}" ${s[k] ? "checked" : ""} ${dis ? "disabled" : ""}><div><div class="lb">${l}${tip(h, l + "说明")}</div></div></div>`;
  m.innerHTML = `<div class="phead"><div><h1>设置</h1></div></div>
  ${own ? `<h2>安全与登录</h2><div class="card"><form id="sf">
   ${chk("allow_registration", "开放注册", "关闭后只有 owner / superadmin 能在「用户」里管理账号；首个账号不受限。公网部署建议关闭。")}
   ${chk("local_login_enabled", "允许账号密码登录", S.oidc_configured ? "关闭后只能用 SSO 登录。先确认 SSO 能登录再关。" : "未配置 SSO，不能关闭（先在下方配置 SSO）。", !S.oidc_configured)}
   <div class="two" style="margin-top:8px">${num("login_max_fails", "登录失败上限", "每邮箱 5 分钟内超过后锁定", 3, 1000)}${num("session_days", "会话有效期（天）", "只影响之后新登录的会话", 1, 90)}</div>
   <h2>消息与存储</h2>
   <div class="two">${num("recipient_limit_per_min", "同一接收人每分钟上限", "超过则网关拒绝，企业微信会静默丢弃超频消息", 1, 10000)}${num("media_retention_days", "媒体保留天数", "超过后文件被清理；0 表示立即过期", 0, 3650)}</div>
   <div class="err" id="se"></div><div style="margin-top:16px"><button class="pri">保存</button></div></form></div>
  <h2>SSO（OIDC）</h2><div class="card"><div class="row" style="margin-bottom:10px">${pill(O.config ? "active" : "disabled")}<span class="hint">来源：${{ console: "控制台", env: "环境变量", "console-disabled": "控制台（已停用）", none: "未配置" }[O.source]}</span></div>
  <form id="of">${(c => `<div class="two"><div><label>显示名称</label><input name="provider_name" value="${esc(c.provider_name || "SSO")}"></div><div><label>Issuer（https://…）</label><input name="issuer" value="${esc(c.issuer || "")}" placeholder="https://auth.example.com/application/o/gateway/"></div></div>
  <div class="two"><div><label>Client ID</label><input name="client_id" value="${esc(c.client_id || "")}"></div><div><label>Client Secret</label><input name="client_secret" type="password" autocomplete="off" placeholder="${c.client_secret_set ? "已设置，留空不改" : ""}"></div></div>
  <div class="help-label"><label>回调地址</label>${tip("在身份提供方登记同一个地址。")}</div><input name="redirect_url" value="${esc(c.redirect_url || O.default_redirect_url)}">
  <div class="two"><div><label>Scopes（空格或逗号分隔）</label><input name="scopes" value="${esc((c.scopes || ["openid", "email", "profile"]).join(" "))}"></div><div><label>邮箱域名白名单（留空=不限制）</label><input name="allowed_domains" value="${esc((c.allowed_domains || []).join(","))}" placeholder="corp.io,example.com"></div></div>
  <div class="help-label"><label>管理员邮箱</label>${tip("匹配的地址首次使用 SSO 登录时会成为 owner。")}</div><input name="admin_emails" value="${esc((c.admin_emails || []).join(","))}">
  <div class="fcheck"><input type="checkbox" name="auto_create" ${c.auto_create !== false ? "checked" : ""}><div><div class="lb">首次登录自动建档${tip("关闭后，只有已存在的账号绑定过 SSO 才能登录")}</div></div></div>
  <div class="fcheck"><input type="checkbox" name="link_by_email" ${c.link_by_email ? "checked" : ""}><div><div class="lb">按已验证邮箱绑定到已有本地账号${tip("仅当 IdP 会验证邮箱时再开，否则别人注册同邮箱即可接管账号")}</div></div></div>`)(O.config || {})}
  <div class="err" id="oe"></div><div class="row" style="margin-top:16px"><button class="pri">保存并校验</button>${O.config ? '<button type="button" class="dng" id="od">停用 SSO</button>' : ""}${O.source.startsWith("console") ? '<button type="button" id="orst">恢复为环境变量</button>' : ""}</div></form></div>
  ${W ? `<h2>企业微信登录${tip("在企业微信后台启用自建应用，将登录成员加入可见范围，并在「网页授权及 JS-SDK」验证本站可信域名。要接收审批通知的 superadmin 须先扫码绑定。")}</h2><div class="card"><div class="row" style="margin-bottom:10px">${pill(W.config?.enabled ? "active" : "disabled")}${tip("使用一个企业微信自建应用。扫码只验证企业成员身份，不会登录企业微信管理后台。")}</div>
  <form id="wf">${(c => `<div class="two"><div><label>CorpID</label><input name="corp_id" value="${esc(c.corp_id || "")}" placeholder="ww…" required></div><div><label>AgentId</label><input name="agent_id" type="number" value="${esc(c.agent_id || "")}" required></div></div>
  <div class="two"><div><label>应用 Secret</label><input name="secret" type="password" autocomplete="off" placeholder="${c.secret_set ? "已设置，留空不改" : ""}"></div><div><label>回调地址（要和应用的可信域名一致）</label><input name="redirect_url" value="${esc(c.redirect_url || W.default_redirect_url)}"></div></div>
  <div class="fcheck"><input type="checkbox" name="require_approval" ${c.require_approval !== false ? "checked" : ""}><div><div class="lb">新成员需要管理员审批${tip("开：第一次扫码的人进入\"待审批\"，批准后才能登录。关：扫码即自动开通 member 账号。已批准的成员始终直接进入")}</div></div></div>
  <div class="fcheck"><input type="checkbox" name="notify" ${c.notify !== false ? "checked" : ""}><div><div class="lb">用这个应用发企业微信通知${tip("有人待审批时通知已绑定企业微信的 superadmin；审批结果通知申请人")}</div></div></div>`)(W.config || {})}
  <div class="err" id="we"></div><div class="row" style="margin-top:16px"><button class="pri">保存并校验</button>${W.config?.enabled ? '${MB.length ? `<span class="hint">已绑定企业微信：${esc(MB.map(b => b.userid).join("、"))}</span><button type="button" id="wunbind">解绑</button>` : ""}<a class="btn" id="wbind" href="/auth/wecom/login?bind=1">把我的账号绑定企业微信</a><button type="button" class="dng" id="wdis">停用</button>' : ""}</div>
  </form></div>` : ""}
  <h2>环境配置${tip("只读。修改环境变量后要重启。")}</h2><div class="card"><table class="kv">${[
    ["对外地址", Y.public_base + (Y.https ? "" : "  ⚠ 非 HTTPS：会话 Cookie 不带 Secure")], ["监听", Y.listen], ["数据库", Y.database], ["媒体目录", Y.media_dir],
    ["出口 IP", Y.egress_ip || "获取失败（企业可信 IP 需要填它）"],
    ["企业微信 API", Y.wecom_base || "默认"], ["并发 worker", Y.workers], ["发送重试", Y.max_attempts + " 次，退避 " + Y.backoff_secs.join("/") + " 秒"], ["事件转发重试", Y.hook_max_attempts + " 次，退避 " + Y.hook_backoff_secs.join("/") + " 秒"],
    ["主密钥版本", Y.master_key_versions.join(", ") + "（当前 v" + Y.current_key_version + "）"],
    ["SSO", Y.oidc ? `${Y.oidc.provider_name} · ${Y.oidc.issuer}` : "未配置"]].map(([k, v]) => `<tr><td>${k}</td><td>${esc(v)}</td></tr>`).join("")}</table>
   ${Y.oidc ? `<div class="hint" style="margin-top:10px">回调地址 ${esc(Y.oidc.redirect_url)} · scopes ${esc(Y.oidc.scopes.join(" "))} · 自动建档 ${Y.oidc.auto_create ? "开" : "关"} · 按邮箱绑定 ${Y.oidc.link_by_email ? "开" : "关"} · 域名白名单 ${esc(Y.oidc.allowed_email_domains.join(",") || "无")} · 管理员邮箱 ${esc(Y.oidc.admin_emails.join(",") || "无")}</div>` : ""}</div>` : ""}
  ${SA ? `<h2>自检告警</h2><div class="card"><form id="saf"><div class="fcheck"><input type="checkbox" name="enabled" ${SA.enabled ? "checked" : ""}><div><div class="lb">网关出问题时主动发通知${tip("长连接掉线超过 5 分钟、应用凭据/权限异常、新增发送或转发失败（死信）时发一条，恢复时再发一条。每个问题只发一次。")}</div></div></div><div class="two"><div><label>用哪个应用发（群机器人或自建应用）</label><select name="app_id"><option value="">（未选）</option>${SAapps.map(a => `<option value="${a.id}" ${a.id === SA.app_id ? "selected" : ""}>${esc(a.name)}</option>`).join("")}</select></div><div><label>接收人（自建应用必填，逗号分隔 UserID 或 @all）</label><input name="to" value="${esc((SA.to || []).join(","))}"></div></div><div class="err" id="sae"></div><div class="row" style="margin-top:12px"><button class="pri">保存</button></div></form></div>` : ""}
  <h2>账号</h2><div class="card"><div class="facts"><span><span class="k">邮箱</span> <b>${esc(ME.email)}</b></span><span><span class="k">角色</span> <b>${esc(ME.role)}</b></span></div></div>
  <h2>外观</h2><div class="card"><div class="row"><button id="th">切换深色 / 浅色</button></div></div>`;
  const wub = $("#wunbind"); if (wub) wub.onclick = async () => { if (!confirm("解绑后，扫码不再直接进入这个账号。继续？")) return; try { await api("/admin/v1/wecom-login/binding", { method: "DELETE" }); toast("已解绑"); route(); } catch (er) { toast(er.message); } };
  const saf = $("#saf");
  if (saf) saf.onsubmit = async e => { e.preventDefault(); const b = { enabled: saf.enabled.checked, app_id: saf.app_id.value, to: saf.to.value.split(",").map(x => x.trim()).filter(Boolean) }; try { await api("/admin/v1/selfalert", { method: "PUT", body: b }); toast("自检告警已保存"); route(); } catch (er) { $("#sae").innerHTML = esc(er.message) + (er.body?.error?.fix ? `<div class="hint">${esc(er.body.error.fix)}</div>` : ""); } };
  const wf = $("#wf");
  if (wf) {
    wf.onsubmit = async e => { e.preventDefault(); const b = {}; for (const el of wf.elements) { if (!el.name) continue; if (el.type === "checkbox") b[el.name] = el.checked; else if (el.name === "secret") { if (el.value) b.secret = el.value; } else b[el.name] = el.value; }
      $("#we").textContent = "校验中…"; try { await api("/admin/v1/wecom-login", { method: "PUT", body: b }); toast("企业微信登录已保存并生效"); route(); } catch (er) { $("#we").innerHTML = esc(er.message) + (er.body?.error?.fix ? `<div class="hint">${esc(er.body.error.fix)}</div>` : ""); } };
    const wd = $("#wdis"); if (wd) wd.onclick = async () => { if (!confirm("停用企业微信登录？已绑定的账号保留，登录页不再显示扫码入口。")) return; await api("/admin/v1/wecom-login", { method: "PUT", body: { enabled: false } }); toast("已停用"); route(); };
  }
  if (new URLSearchParams(location.search).get("wecom_bound")) toast("已绑定企业微信");
  const of = $("#of");
  if (of) {
    of.onsubmit = async e => { e.preventDefault(); const b = {}; for (const el of of.elements) { if (!el.name) continue; if (el.type === "checkbox") b[el.name] = el.checked; else if (el.name === "client_secret") { if (el.value) b[el.name] = el.value; } else b[el.name] = el.value; }
      $("#oe").textContent = "校验中…"; try { await api("/admin/v1/oidc", { method: "PUT", body: b }); toast("SSO 已保存并生效"); route(); } catch (er) { $("#oe").innerHTML = esc(er.message) + (er.body?.error?.fix ? `<div class="hint">${esc(er.body.error.fix)}</div>` : ""); } };
    const od = $("#od"); if (od) od.onclick = async () => { if (!confirm("停用 SSO？本地密码登录会被强制开启。")) return; await api("/admin/v1/oidc", { method: "PUT", body: { enabled: false } }); toast("SSO 已停用"); route(); };
    const rs = $("#orst"); if (rs) rs.onclick = async () => { if (!confirm("丢弃控制台里的 SSO 配置，改用环境变量？")) return; await api("/admin/v1/oidc", { method: "DELETE" }); toast("已恢复"); route(); };
  }
  const f = $("#sf");
  if (f) f.onsubmit = async e => { e.preventDefault(); const b = {}; for (const el of f.elements) { if (!el.name) continue; if (el.type === "checkbox") { if (!el.disabled) b[el.name] = el.checked; } else b[el.name] = +el.value; }
    try { await api("/admin/v1/settings", { method: "PUT", body: b }); toast("已保存"); $("#se").textContent = ""; } catch (er) { $("#se").innerHTML = esc(er.message) + (er.body?.error?.fix ? `<div class="hint">${esc(er.body.error.fix)}</div>` : ""); } };
  $("#th").onclick = () => { const r = document.documentElement; const n = r.dataset.theme === "dark" ? "light" : "dark"; r.dataset.theme = n; localStorage.theme = n; };
}
async function users(m) {
  const d = await api("/admin/v1/users");
  const sup = isSuper();
  const pend = d.users.filter(u => u.approval !== "approved");
  const rest = d.users.filter(u => u.approval === "approved");
  const nm = u => u.name ? `${esc(u.name)} <span class="hint">${esc(u.email.endsWith("@wecom.invalid") ? u.email.replace("@wecom.invalid", "") : u.email)}</span>` : esc(u.email.endsWith("@wecom.invalid") ? u.email.replace("@wecom.invalid", "") + "（企业微信）" : u.email);
  const how = u => [u.has_password ? "密码" : "", u.wecom ? "企业微信" : "", !u.has_password && !u.wecom ? "SSO" : ""].filter(Boolean).join(" + ");
  const priv = u => u.role === "owner" || u.role === "superadmin";
  const roleCell = u => (priv(u) && !sup) ? `<span class="badge">${esc(u.role)}</span>` : `<select data-role="${u.id}" style="width:auto;height:30px">${(sup ? ["superadmin", "owner", "member"] : ["member"]).map(r => `<option ${u.role === r ? "selected" : ""}>${r}</option>`).join("")}</select>`;
  m.innerHTML = `<div class="phead"><div><h1>用户${tip("停用或降级会结束该用户的会话。只有 superadmin 能管理 owner 或 superadmin；至少保留一个启用的 superadmin。")}</h1></div></div>
  ${pend.length ? `<h2>入驻申请 ${pend.some(u => u.approval === "pending") ? `<span class="badge warn">${pend.filter(u => u.approval === "pending").length} 待审批</span>` : ""}</h2><div class="twrap"><table><thead><tr><th>成员</th><th>状态</th><th>申请时间</th><th></th></tr></thead><tbody>${pend.map(u => `<tr><td><b style="font-weight:500">${nm(u)}</b></td><td>${pill(u.approval === "pending" ? "awaiting" : "rejected")}</td><td style="color:var(--tx2);font-size:12.5px;white-space:nowrap">${t(u.created_at)}</td>
  <td style="text-align:right;white-space:nowrap"><button class="pri mini" data-ap="${u.id}" data-r="member">批准</button> ${sup ? `<button class="mini" data-ap="${u.id}" data-r="owner">批准为 owner</button> ` : ""}${u.approval === "pending" ? `<button class="dng mini" data-rj="${u.id}">拒绝</button> ` : ""}<button class="dng mini" data-del="${u.id}">删除</button></td></tr>`).join("")}</tbody></table></div>` : ""}
  <h2>成员</h2>${rest.length ? `<div class="twrap"><table><thead><tr><th>成员</th><th>角色</th><th>登录方式</th><th class="num">应用</th><th>状态</th><th>创建</th><th></th></tr></thead><tbody>${rest.map(u => { const lock = priv(u) && !sup; return `<tr><td><b style="font-weight:500">${nm(u)}</b>${u.id === ME.id ? ' <span class="hint">（你）</span>' : ""}</td>
  <td>${roleCell(u)}</td>
  <td style="color:var(--tx2)">${esc(how(u))}</td><td class="num">${u.apps ? `<a href="#" data-apl="${u.id}" title="${esc((u.app_list || []).map(x => x.name).join("、"))}">${u.apps}</a><div class="hint" id="apl-${u.id}" style="display:none;text-align:left">${(u.app_list || []).map(x => `<a href="#/apps/${x.id}">${esc(x.name)}</a>`).join("<br>")}</div>` : 0}</td><td>${pill(u.disabled ? "disabled" : "active")}</td><td style="color:var(--tx2);font-size:12.5px;white-space:nowrap">${t(u.created_at)}</td>
  <td style="text-align:right;white-space:nowrap">${lock ? '<span class="hint">仅 superadmin 可管理</span>' : `<button class="mini" data-dis="${u.id}" data-v="${u.disabled ? 0 : 1}">${u.disabled ? "启用" : "停用"}</button> <button class="dng mini" data-del="${u.id}">删除</button>`}</td></tr>`; }).join("")}</tbody></table></div>` : `<div class="empty"><div class="t">暂无成员</div></div>`}`;
  const run = async (fn) => { try { await fn(); route(); } catch (e) { toast(e.message); route(); } };
  m.querySelectorAll("[data-apl]").forEach(b => b.onclick = e => { e.preventDefault(); const d = $("#apl-" + b.dataset.apl, m); d.style.display = d.style.display === "none" ? "block" : "none"; });
  m.querySelectorAll("[data-role]").forEach(s => s.onchange = () => run(() => api("/admin/v1/users/" + s.dataset.role, { method: "PATCH", body: { role: s.value } })));
  m.querySelectorAll("[data-dis]").forEach(b => b.onclick = () => run(() => api("/admin/v1/users/" + b.dataset.dis, { method: "PATCH", body: { disabled: b.dataset.v === "1" } })));
  m.querySelectorAll("[data-del]").forEach(b => b.onclick = () => confirm("删除该用户？") && run(() => api("/admin/v1/users/" + b.dataset.del, { method: "DELETE" })));
  m.querySelectorAll("[data-ap]").forEach(b => b.onclick = () => run(async () => { await api("/admin/v1/users/" + b.dataset.ap + "/approve", { method: "POST", body: { role: b.dataset.r } }); toast("已批准"); await refreshMe(); }));
  m.querySelectorAll("[data-rj]").forEach(b => b.onclick = () => confirm("拒绝该申请？对方再次扫码会看到“被拒绝”。") && run(async () => { await api("/admin/v1/users/" + b.dataset.rj + "/reject", { method: "POST" }); toast("已拒绝"); await refreshMe(); }));
}
async function refreshMe() { try { ME = await api("/auth/me"); } catch { } }
async function audit(m) {
  const d = await api("/admin/v1/audit?limit=200");
  m.innerHTML = `<div class="phead"><div><h1>审计日志${tip("最近 200 条管理操作，不记录密钥。")}</h1></div></div>
  ${d.audit.length ? `<div class="twrap"><table><thead><tr><th>时间</th><th>操作者</th><th>操作</th><th>对象</th></tr></thead><tbody>${d.audit.map(a => `<tr><td style="white-space:nowrap;color:var(--tx2);font-size:12.5px">${t(a.created_at)}</td><td class="mono" style="font-size:12px">${esc(a.actor || "-")}</td><td><span class="badge">${esc(a.action)}</span></td><td class="mono" style="font-size:12px">${esc(a.target || "")}</td></tr>`).join("")}</tbody></table></div>` : `<div class="empty">${icon("audit")}<div class="t">暂无审计记录</div></div>`}`;
}
document.documentElement.dataset.theme = localStorage.theme || "dark";
boot();

// ---------- 开通渠道：每种渠道哪些步骤网关自动做、哪些要人点一次，并在粘贴凭据后自检
const SETUP_FORMS = {
  kf: { kind: "kf", fields: [["name", "名称", "text"], ["corp_id", "CorpID", "text"], ["secret", "微信客服 Secret", "password"]] },
  aibot_long_conn: { kind: "aibot", aibot_mode: "long_conn", fields: [["name", "名称", "text"], ["bot_id", "BotID", "text"], ["secret", "Secret", "password"]] },
  aibot_url_cb: { kind: "aibot", aibot_mode: "url_cb", fields: [["name", "名称", "text"]] },
  app: { kind: "app", fields: [["name", "名称", "text"], ["corp_id", "CorpID", "text"], ["agent_id", "AgentId", "number"], ["secret", "Secret", "password"]] },
  robot: { kind: "robot", fields: [["name", "名称", "text"], ["webhook_url", "Webhook 地址", "text"]] },
};

// 调用：每种渠道开通后怎么用（原「调用地址」页的内容，按渠道类型归位）
const CALL = {
  kf: () => [["自定义 curl", (b, k, t) => ({ url: `curl -X POST ${b}/v1/kf/send \\\n  -H "Authorization: Bearer ${k}" \\\n  -H "Content-Type: application/json" \\\n  -d '{"open_kfid":"客服账号ID","touser":"客户external_userid","msgtype":"text","text":{"content":"你好"}}'`, note: "微信客服只能回复主动来信的客户：每条客户消息可回 5 次，48 小时内有效。客服账号 ID 和客户 ID 在「应用」里该渠道的会话中查看。Key 用该渠道应用的 API Key。" })]],
  aibot: () => [["自定义 curl", (b, k, t) => ({ url: `curl -X POST ${b}/v1/messages \\\n  -H "Authorization: Bearer ${k}" \\\n  -H "Content-Type: application/json" \\\n  -d '{"type":"text","chat_id":"会话ID","chat_type":"single","content":"你好"}'`, note: "智能机器人的会话 ID 来自收到的回调事件（单聊是对方 userid，群聊是 chatid）。URL 回调模式只能用事件里一次性的 response_url 回复，详见应用页。Key 用该渠道应用的 API Key。" })]],
  app: () => WIZ,
  robot: () => WIZ.filter(w => w[0] === "curl"),
};
function callPanel(m, kind) {
  const base = location.origin, list = CALL[kind]();
  const box = $("#sc2", m); let cur = 0;
  const keep = window.__callKey || { k: "", t: "@all" };
  box.innerHTML = `<h2>开通后怎么调用</h2><div class="card"><div class="two"><div><div class="help-label"><label>API Key</label>${tip("在应用详情里创建；只显示一次。本页仅在浏览器内拼接地址。")}</div><input id="wk" placeholder="wk_live_…" autocomplete="off" value="${esc(keep.k)}"></div><div><label>收件人（userid，@all 表示全员）</label><input id="wt" value="${esc(keep.t)}"></div></div>
  </div>
  ${list.length > 1 ? `<div class="seg" id="wsrc" style="margin:16px 0 10px;flex-wrap:wrap;max-width:100%">${list.map(([id, n], i) => `<button type="button" data-i="${i}" class="${i ? "" : "on"}">${esc(n)}</button>`).join("")}</div>` : '<div style="height:12px"></div>'}<div id="wout"></div>`;
  const draw = () => {
    const k = $("#wk", m).value.trim() || "wk_live_你的Key", tt = $("#wt", m).value.trim() || "@all", t = encodeURIComponent(tt).replace("%40", "@");
    window.__callKey = { k: $("#wk", m).value.trim(), t: tt };
    const isCurl = list[cur][0] === "curl" || list[cur][0] === "自定义 curl";
    const r = list[cur][2] ? list[cur][2](base, k, isCurl ? tt : t) : list[cur][1](base, k, isCurl ? tt : t);
    $("#wout", m).innerHTML = `<div class="card">${isCurl ? `<div class="term"><div class="term-head">${icon("term")}curl<span class="acts"><button class="mini" data-copy="${esc(r.url)}">复制</button></span></div><pre>${esc(r.url)}</pre></div>` : `<label>Webhook 地址</label>${copyBox(r.url)}`}<div class="hint" style="margin-top:10px;line-height:1.6">${esc(r.note)}</div></div>`;
  };
  const ws = $("#wsrc", m); if (ws) ws.onclick = e => { const b = e.target.closest("button"); if (!b) return; cur = +b.dataset.i; ws.querySelectorAll("button").forEach(x => x.classList.toggle("on", x === b)); draw(); };
  $("#wk", m).oninput = draw; $("#wt", m).oninput = draw; draw();
}
async function setupCheck(a, out) {
  const row = (lv, txt, more) => `<div class="chk ${lv}"><span class="badge ${lv}">${lv === "ok" ? "通过" : lv === "bad" ? "未通过" : "提示"}</span><div>${esc(txt)}${more ? `<div class="hint">${esc(more)}</div>` : ""}</div></div>`;
  const rows = [];
  out.innerHTML = '<div class="hint">正在自检…</div>';
  try {
    if (a.kind === "app") {
      const v = await api(`/admin/v1/apps/${a.id}/verify`, { method: "POST" });
      rows.push(row("ok", "凭据有效，企业微信接受了 CorpID / AgentId / Secret", v.app_name ? "应用名称：" + v.app_name : ""));
    } else if (a.kind === "kf") {
      const l = await api(`/admin/v1/apps/${a.id}/kf/accounts`);
      const n = (l.accounts || l.account_list || []).length;
      rows.push(row("ok", "微信客服 Secret 有效，能读取客服账号", `当前 ${n} 个客服账号`));
    } else if (a.kind === "aibot" && a.aibot?.mode === "long_conn") {
      let st = "";
      for (let i = 0; i < 8; i++) { const c = await api("/admin/v1/apps/" + a.id); st = c.aibot?.conn_state || ""; if (st === "connected" || st === "auth_failed") { if (c.aibot?.last_error) rows.push(row("bad", "连接失败", c.aibot.last_error)); break; } await new Promise(r => setTimeout(r, 2500)); }
      rows.push(st === "connected" ? row("ok", "长连接已建立") : row(st === "auth_failed" ? "bad" : "warn", "长连接状态：" + (st || "未知"), st === "auth_failed" ? "BotID 或 Secret 不对，到企业微信重新复制" : "稍后点「重新自检」"));
    } else if (a.kind === "aibot") {
      const r = await api(`/admin/v1/apps/${a.id}/aibot/selftest`, { method: "POST" });
      rows.push(r.get_verify && r.post_decrypt ? row("ok", "网关自己签一遍回调：验签和解密都通过", "接着到企业微信填 URL、Token、EncodingAESKey 并保存，企业微信会再校验一次") : row("bad", "回调自检未通过", JSON.stringify(r)));
    } else {
      rows.push(row("ok", "已保存。群机器人没有回调，到「发送测试」发一条试试"));
    }
  } catch (er) { rows.push(row("bad", er.message, er.body?.error?.detail?.reason || er.body?.error?.fix || "")); }
  out.innerHTML = rows.join("");
}
async function setup(m) {
  const g = await api("/admin/v1/setup/guide");
  let cur = 0, made = null;
  m.innerHTML = `<div class="phead"><div><h1>接入向导${tip(g.note)}</h1></div></div>

  <div class="seg" id="sk" style="margin:16px 0 10px;flex-wrap:wrap">${g.types.map((t, i) => `<button type="button" data-i="${i}" class="${i ? "" : "on"}">${esc(t.name)}</button>`).join("")}</div><div id="sb"></div>`;
  const draw = () => {
    const t = g.types[cur], f = SETUP_FORMS[t.kind];
    const steps = t.steps.map((s, i) => `<li class="stp"><span class="num">${i + 1}</span><div class="stb"><span class="badge ${s.who === "gateway" ? "ok" : "warn"}">${s.who === "gateway" ? "自动" : "手动"}</span> ${esc(s.text)}${s.doc ? `<div class="hint"><a href="${esc(s.doc)}" target="_blank" rel="noopener">官方文档</a></div>` : ""}</div></li>`).join("");
    const form = made ? "" : `<h2>粘贴凭据</h2><div class="card"><form id="sf">${f.fields.map(([n, l, ty]) => `<label>${l}</label><input name="${n}" type="${ty}" required autocomplete="off">`).join("")}<div class="hint" style="margin-top:8px">${t.kind === "aibot_url_cb" ? "URL 回调不需要凭据，保存后生成回调 URL、Token、EncodingAESKey。" : "保存时网关会向企业微信校验凭据，Secret 加密存储。"}</div><div class="err" id="se"></div><div style="margin-top:16px"><button class="pri">校验并保存</button></div></form></div>`;
    const done = made ? `<h2>结果</h2><div class="card">${made.callback_token ? `<div class="hint">回调参数只显示这一次，复制后填到企业微信：</div><label>回调 URL</label>${copyBox(made.callback.url)}<label>Token</label>${copyBox(made.callback_token)}<label>EncodingAESKey</label>${copyBox(made.callback_aes_key)}<div style="height:12px"></div>` : ""}<h3 style="margin:8px 0">自检</h3><div id="sc"></div><div style="margin-top:14px;display:flex;gap:8px;flex-wrap:wrap"><button id="sr" type="button">重新自检</button><a class="btn" href="#/apps/${made.id}">打开应用</a><button id="sn" type="button">再开通一个</button></div></div>` : "";
    $("#sb", m).innerHTML = `${t.caveat ? `<div class="help-row">接入须知${tip(t.caveat, "接入须知")}</div>` : ""}<ol class="stl">${steps}</ol>${form}${done}<div id="sc2"></div>`;
    callPanel(m, f.kind);
    if (made) { setupCheck(made, $("#sc", m)); $("#sr", m).onclick = () => setupCheck(made, $("#sc", m)); $("#sn", m).onclick = () => { made = null; draw(); }; }
    else $("#sf", m).onsubmit = async e => {
      e.preventDefault(); const o = Object.fromEntries(new FormData(e.target)); if (o.agent_id) o.agent_id = +o.agent_id; o.kind = f.kind; if (f.aibot_mode) o.aibot_mode = f.aibot_mode;
      const b = e.target.querySelector("button.pri"); b.disabled = true; $("#se", m).textContent = "";
      try { made = await api("/admin/v1/apps", { method: "POST", body: o }); draw(); } catch (er) { b.disabled = false; $("#se", m).textContent = er.message + (er.body?.error?.detail?.reason ? "（企业微信返回：" + er.body.error.detail.reason + "）" : ""); }
    };
  };
  $("#sk", m).onclick = e => { const b = e.target.closest("button"); if (!b) return; cur = +b.dataset.i; made = null; m.querySelectorAll("#sk button").forEach(x => x.classList.toggle("on", x === b)); draw(); };
  draw();
}
