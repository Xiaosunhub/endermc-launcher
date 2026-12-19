//! Modern WebView UI (default when double-clicked). Uses the Edge WebView2
//! engine on Windows, so modern CSS (flex, gradients, animations) works.
//! Game logic lives in Rust; this module renders HTML and bridges JS <-> Rust.

use crate::launcher::{self, StartParams};
use crate::{gui::GuiSettings, modrinth, progress, ui};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use web_view::{Content, Handle, WebView};

/// WebView handle captured on first invoke, used by the log sink to push
/// launcher output (download progress, game stdout, crash info) into the page.
static WV_HANDLE: std::sync::OnceLock<Mutex<Option<Handle<()>>>> = std::sync::OnceLock::new();
static LOG_BUFFER: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn wv_handle_slot() -> &'static Mutex<Option<Handle<()>>> {
    WV_HANDLE.get_or_init(|| Mutex::new(None))
}

/// Install a ui::sink that forwards every launcher log line to the WebView.
fn install_log_sink() {
    crate::ui::set_sink(std::sync::Arc::new(|line: &str| {
        LOG_BUFFER.lock().unwrap().push(line.to_string());
        if let Some(h) = wv_handle_slot().lock().unwrap().as_ref() {
            // Structured progress markers -> real progress bar, not log text.
            let js = if let Some(rest) = line.strip_prefix("[[PROGRESS]]") {
                let mut it = rest.splitn(2, '|');
                let pct = it.next().unwrap_or("0");
                let label = it.next().unwrap_or("");
                format!("cbProgress({}, {})", pct, js_string(label))
            } else {
                // Skip carriage-return fragments in GUI log view.
                if line.starts_with('\r') { return; }
                format!("cbLog({})", js_string(line))
            };
            let _ = h.dispatch(move |wv| { let _ = wv.eval(&js); Ok(()) });
        }
    }));
}


/// Snapshot of UI state shared with the JS bridge (accessed from the invoke
/// handler and background threads).
#[derive(Default)]
struct AppState {
    settings: GuiSettings,
    versions: Vec<(String, String, String)>, // name, channel, date
    latest_release: String,
    latest_snapshot: String,
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < '\u{20}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn js_string(s: &str) -> String {
    format!("\"{}\"", escape_json(s))
}

// ---------------------------------------------------------------------------
// HTML — a single, complete document. Dark navy theme, sidebar + 5 pages.
// ---------------------------------------------------------------------------
const HTML: &str = r####"<!DOCTYPE html><html lang="zh-CN"><head><meta charset="UTF-8"><title>EnderMC</title>
<style>
:root{--bg:#0d1626;--side:#111d31;--card:#18273d;--card2:#213652;--line:#2b4565;--txt:#e8f0fb;--mut:#8ba5c6;
--acc:#4ade80;--acc2:#38bdf8;--red:#f87171;--r:14px}
*{box-sizing:border-box;margin:0;padding:0}
body{font-family:"Microsoft YaHei UI","Segoe UI",sans-serif;background:var(--bg);color:var(--txt);height:100vh;overflow:hidden;display:flex;font-size:14px}
#side{width:218px;background:linear-gradient(180deg,#152644,#0b1524);border-right:1px solid var(--line);display:flex;flex-direction:column;flex-shrink:0}
.brand{padding:28px 22px 20px}
.brand h1{font-size:26px;font-weight:800;background:linear-gradient(90deg,#4ade80,#38bdf8);-webkit-background-clip:text;background-clip:text;color:transparent}
.brand p{color:var(--mut);font-size:11px;margin-top:4px;letter-spacing:.5px}
.nav{padding:10px 12px;display:flex;flex-direction:column;gap:5px}
.nav button{display:flex;gap:12px;align-items:center;width:100%;padding:12px 16px;border:0;border-radius:10px;background:transparent;color:var(--mut);font:600 14px inherit;cursor:pointer;text-align:left;transition:.18s}
.nav button:hover{background:rgba(255,255,255,.06);color:var(--txt)}
.nav button.on{background:linear-gradient(90deg,rgba(74,222,128,.18),rgba(56,189,248,.05));color:var(--acc);box-shadow:inset 3px 0 var(--acc)}
.nav button i{font-style:normal;font-size:18px;width:24px;text-align:center}
.side-foot{margin-top:auto;padding:18px 22px;border-top:1px solid var(--line);color:var(--mut);font-size:11px;line-height:1.8}
#main{flex:1;display:flex;flex-direction:column;min-width:0}
.topbar{height:60px;display:flex;align-items:center;padding:0 30px;border-bottom:1px solid var(--line);flex-shrink:0}
.topbar h2{font-size:18px;font-weight:700}
.badge{margin-left:auto;color:var(--mut);font-size:12px;background:var(--card);padding:6px 14px;border-radius:20px;border:1px solid var(--line)}
.pages{flex:1;overflow:auto;padding:24px 30px;scrollbar-width:thin;scrollbar-color:var(--line) transparent}
.page{display:none;animation:fade .25s ease}.page.on{display:block}
@keyframes fade{from{opacity:0;transform:translateY(8px)}to{opacity:1;transform:none}}
.card{background:var(--card);border:1px solid var(--line);border-radius:var(--r);padding:20px 24px;margin-bottom:16px;box-shadow:0 8px 26px rgba(0,0,0,.3)}
.card h3{font-size:12px;color:var(--mut);font-weight:700;margin-bottom:14px;text-transform:uppercase;letter-spacing:1.2px}
.row{display:flex;gap:12px;align-items:center;flex-wrap:wrap}.col{flex:1;min-width:170px}
label{display:block;color:var(--mut);font-size:12px;margin-bottom:6px}
input,select{width:100%;background:#0c1727;border:1px solid var(--line);color:var(--txt);border-radius:9px;padding:10px 12px;font:14px inherit;outline:none;transition:.2s}
input:focus,select:focus{border-color:var(--acc2);box-shadow:0 0 0 3px rgba(56,189,248,.12)}
input[type=checkbox]{width:auto;vertical-align:middle;accent-color:var(--acc)}
button.btn{background:var(--card2);color:var(--txt);border:1px solid var(--line);border-radius:9px;padding:10px 16px;font:600 13px inherit;cursor:pointer;transition:.18s;white-space:nowrap}
button.btn:hover{background:var(--line);transform:translateY(-1px)}
button.btn:disabled{opacity:.45;cursor:not-allowed;transform:none}
button.primary{background:linear-gradient(135deg,#22c55e,#16a34a);border:0;color:#fff;font-size:17px;padding:15px 40px;font-weight:800;box-shadow:0 8px 22px rgba(34,197,94,.3)}
button.primary:hover{transform:translateY(-2px);box-shadow:0 12px 28px rgba(34,197,94,.45)}
.hero{background:linear-gradient(135deg,#1b2c46,#223c58);border:1px solid var(--line);border-radius:var(--r);padding:26px;margin-bottom:16px;position:relative;overflow:hidden}
.hero:after{content:"";position:absolute;right:-30px;top:-60px;width:210px;height:210px;background:radial-gradient(circle,rgba(74,222,128,.16),transparent 70%)}
.hero h3{font-size:22px;margin-bottom:5px}.hero p{color:var(--mut);font-size:13px}
.latest{display:flex;gap:16px;margin:16px 0;flex-wrap:wrap}
.latest div{background:rgba(0,0,0,.2);padding:9px 14px;border-radius:10px;font-size:12px;color:var(--mut)}
.latest b{color:var(--acc2);font-size:14px;margin-left:6px}
table.list{width:100%;border-collapse:collapse;font-size:13px}
table.list th{text-align:left;color:var(--mut);font-weight:600;padding:10px 12px;border-bottom:1px solid var(--line);background:var(--card);position:sticky;top:0}
table.list td{padding:10px 12px;border-bottom:1px solid rgba(255,255,255,.04)}
table.list tr{cursor:pointer}table.list tr:hover td{background:rgba(56,189,248,.08)}
table.list tr.sel td{background:rgba(74,222,128,.13)}
.listbox{max-height:420px;overflow:auto;border:1px solid var(--line);border-radius:10px;background:#0c1727}
.probe{margin-top:12px;border:1px solid var(--line);border-radius:10px;padding:14px 16px;background:#0c1727;font-size:13px;line-height:1.7}
.probe .pv{font-weight:700;font-size:14px}.probe .ok{color:var(--acc)}.probe .warn{color:#fbbf24}.probe .bad{color:var(--red)}
.probe .meta{color:var(--mut);font-size:12px;margin:6px 0}
.probe .motd{color:var(--acc2);font-size:12px;margin:6px 0;word-break:break-all}
.probe .tip{color:var(--mut);font-size:12px;margin-top:8px;border-top:1px solid var(--line);padding-top:8px}
.probe button{margin-top:10px}
#log{background:#091323;border:1px solid var(--line);border-radius:10px;padding:14px;height:calc(100vh - 190px);min-height:280px;overflow:auto;font:12px/1.65 Consolas,monospace;color:#b8d4e8;white-space:pre-wrap;word-break:break-all}
.hint{color:var(--mut);font-size:12px;line-height:1.7;margin-top:10px}
#toast{position:fixed;bottom:22px;right:22px;background:var(--card2);border:1px solid var(--line);border-left:3px solid var(--acc);padding:13px 20px;border-radius:10px;box-shadow:0 8px 26px rgba(0,0,0,.4);font-size:13px;opacity:0;transform:translateY(10px);transition:.3s;pointer-events:none;max-width:380px;z-index:99}
#toast.on{opacity:1;transform:none}
.bar{height:7px;background:#0c1727;border-radius:4px;overflow:hidden;margin-top:12px;display:none;position:relative}
.bar.on{display:block}.bar i{display:block;height:100%;width:0%;background:linear-gradient(90deg,var(--acc2),var(--acc));transition:width .2s}
.bar.indet i{width:30%;animation:slide 1.2s ease-in-out infinite}
@keyframes slide{0%{margin-left:-30%}100%{margin-left:100%}}
</style></head><body>
<div id="side">
 <div class="brand"><h1>EnderMC</h1><p>Minecraft Launcher · CN Edition</p></div>
 <div class="nav">
  <button class="on" data-p="home"><i>⌂</i>主页</button>
  <button data-p="dl"><i>↓</i>下载游戏</button>
  <button data-p="mods"><i>⊞</i>Mod 下载</button>
  <button data-p="acct"><i>◈</i>账号</button>
  <button data-p="set"><i>⚙</i>设置</button>
  <button data-p="log"><i>≡</i>日志</button>
 </div>
 <div class="side-foot">✓ 系统证书库 · 证书问题已修<br>✓ BMCLAPI 国内镜像加速<br>✓ 离线皮肤 / Yggdrasil 登录<br>✓ Modrinth 一键下载</div>
</div>
<div id="main">
 <div class="topbar"><h2 id="ttl">主页</h2><span class="badge" id="status">就绪</span></div>
 <div class="pages">
  <div class="page on" id="p-home">
   <div class="hero"><h3>▶ 开始游戏</h3><p>选择版本与玩家，一键启动 Minecraft</p>
    <div class="row" style="margin:18px 0 4px"><div class="col"><label>当前账号</label><select id="acctSel" onchange="onAcctChange()"><option>加载中…</option></select></div><button class="btn" onclick="go('acct')">＋ 管理账号</button></div>
    <div class="row" style="margin:12px 0 4px"><div class="col"><label>游戏版本</label><select id="ver"><option>(加载中…)</option></select></div><button class="btn" onclick="ask('refresh')">🔄 刷新版本</button></div>
    <div class="latest"><div>最新正式版 <b id="rel">-</b></div><div>最新快照 <b id="snap">-</b></div></div>
   </div>
   <div class="card"><h3>服务器检测 · 直连</h3>
    <div class="row"><div class="col"><label>服务器地址（可带端口，如 0b0t.us:25565）</label><input id="srv" placeholder="0b0t.us" onkeydown="if(event.key==='Enter')askProbe()"></div>
     <button class="btn" onclick="askProbe()">🔍 检测服务器</button></div>
    <div id="probeBox" class="probe" style="display:none"></div>
    <div class="hint" style="margin-top:8px">检测会判断该服是否要求正版账号、游戏版本与安全聊天设置，并告诉你当前账号能否进入。「直连进服」= 启动后自动连到该服务器。</div>
   </div>
   <div class="card"><h3>玩家设置</h3><div class="row">
    <div class="col"><label>玩家名（离线）</label><input id="user" placeholder="Ender_"></div>
    <div class="col"><label>皮肤 PNG（可选）</label><input id="skin" placeholder="E:/ender.png"></div>
    <button class="btn" onclick="ask('browse_skin')">浏览…</button>
   </div></div>
   <div class="card" style="text-align:center"><button class="btn primary" id="launch" onclick="askLaunch()">▶ 启动游戏</button>
    <div style="margin-top:12px"><button class="btn" onclick="askLaunchServer()">🚀 直连进服</button></div>
    <div class="bar" id="bar"><i></i></div><div class="hint" id="progHint"></div><div class="hint">下载版本请到「下载游戏」· Mod 到「Mod 下载」· 账号到「账号」· 高级参数到「设置」</div>
   </div>
  </div>
  <div class="page" id="p-dl">
   <div class="card"><h3>下载游戏版本</h3><div class="row">
    <select id="filter" style="width:150px" onchange="renderVers()"><option>全部版本</option><option>正式版</option><option>测试版</option></select>
    <button class="btn" onclick="ask('refresh')">🔄 刷新列表</button>
    <button class="btn" style="margin-left:auto" onclick="askInstall()">⬇ 安装选中版本</button>
   </div></div>
   <div class="listbox"><table class="list"><thead><tr><th style="width:55%">版本</th><th>类型</th><th>发布日期</th></tr></thead><tbody id="vlist"></tbody></table></div>
  </div>
  <div class="page" id="p-mods">
   <div class="card"><h3>Modrinth Mod 下载</h3><div class="row">
    <input id="mq" style="flex:2" placeholder="搜索 Mod，如 fabric api" onkeydown="if(event.key==='Enter')askSearch()">
    <select id="ml" style="width:115px"><option>fabric</option><option>forge</option><option>neoforge</option><option>quilt</option></select>
    <input id="mv" style="width:105px" placeholder="1.21.1"><button class="btn" onclick="askSearch()">🔍 搜索</button>
   </div><div class="row" style="margin-top:12px"><button class="btn" onclick="askModDownload()">⬇ 下载选中</button><button class="btn" onclick="ask('mod_folder')">📁 打开 mods 目录</button></div></div>
   <div class="listbox"><table class="list"><thead><tr><th style="width:45%">名称</th><th>简介</th><th>下载量</th></tr></thead><tbody id="mlist"></tbody></table></div>
   <div class="hint" id="mstatus"></div>
  </div>
  <div class="page" id="p-acct">
   <div class="card"><h3>已保存的账号</h3>
    <div class="listbox" style="max-height:240px"><table class="list"><thead><tr><th style="width:22%">类型</th><th>玩家名</th><th style="width:42%">说明</th><th style="width:12%">操作</th></tr></thead><tbody id="acctList"></tbody></table></div>
    <div class="hint">选择账号后点「设为当前」。微软账号可进正版验证服；外置账号进接入同一认证源的服务器；离线账号可进离线服（online-mode=false）与不校验正版的外置服。进服前可到主页「服务器检测」确认该服要求。</div>
   </div>
   <div class="card"><h3>微软正版登录（官方 OAuth，合法）</h3>
    <div class="hint" style="margin-top:0">点击登录后，会显示一个验证码和网址。在浏览器中打开网址、输入验证码登录你的微软账号即可。全程使用官方设备码流程，不收集你的密码。</div>
    <div class="row" style="margin-top:12px"><button class="btn primary" style="font-size:14px;padding:10px 24px" onclick="ask('msa_login_start')">🔐 开始微软登录</button></div>
    <div id="msaCode" style="display:none;margin-top:14px;background:#0c1727;border:1px solid var(--acc2);border-radius:10px;padding:14px">
      <div style="color:var(--mut);font-size:12px;margin-bottom:6px">请在浏览器打开：</div>
      <div id="msaUri" style="color:var(--acc2);word-break:break-all;margin-bottom:10px"></div>
      <div style="color:var(--mut);font-size:12px;margin-bottom:6px">输入验证码：</div>
      <div id="msaUserCode" style="font:700 26px Consolas,monospace;color:var(--acc);letter-spacing:3px"></div>
    </div>
    <div class="hint" id="acctStatus" style="margin-top:10px"></div>
   </div>
   <div class="card"><h3>外置登录（Yggdrasil / LittleSkin）</h3>
    <div class="row"><div class="col"><label>认证服务器</label><input id="ygServer" placeholder="https://littleskin.cn/api/yggdrasil" value="littleskin"></div></div>
    <div class="row" style="margin-top:12px"><div class="col"><label>账号</label><input id="ygUser" placeholder="邮箱或用户名"></div><div class="col"><label>密码</label><input id="ygPass" type="password" placeholder="密码"></div></div>
    <div class="row" style="margin-top:12px"><button class="btn" onclick="askYgg()">登录外置账号</button></div>
    <div class="hint">外置登录由第三方认证服务器提供，用于进入支持该服务器的游戏服务器；与微软正版账号体系相互独立。</div>
   </div>
  </div>
  <div class="page" id="p-set">
   <div class="card"><h3>基本设置</h3>
    <div class="row"><div class="col"><label>主目录 (.minecraft)</label><input id="dir"></div><button class="btn" onclick="ask('browse_dir')">浏览…</button></div>
    <div class="row" style="margin-top:14px"><div class="col"><label>自定义 UUID（留空自动生成）</label><input id="uuid" placeholder="xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"></div></div>
    <div class="row" style="margin-top:14px"><div class="col"><label>JVM 参数</label><input id="jvm" placeholder="-Xmx4G -XX:+UseG1GC"></div></div>
    <div class="row" style="margin-top:16px"><label><input type="checkbox" id="mirror" style="margin-right:8px">使用国内镜像加速（BMCLAPI）</label></div>
    <div class="row" style="margin-top:18px"><button class="btn" onclick="askSave()">💾 保存设置</button></div>
    <div class="hint" style="margin-top:14px">镜像开启后下载/安装均走 BMCLAPI；证书校验仍使用系统证书库。</div>
   </div>
  </div>
  <div class="page" id="p-log"><div class="card"><h3>运行日志</h3>
    <div class="row" style="margin-bottom:12px"><button class="btn" onclick="copyLog()">📋 复制日志</button><button class="btn" onclick="exportLog()">💾 导出到文件</button><button class="btn" onclick="ask('log_clear')">🗑 清空</button></div>
    <div id="log"></div>
    <div class="hint" id="diagHint"></div>
   </div></div>
 </div>
</div>
</div>
<div id="toast"></div>
<script>
function ask(a,data){try{external.invoke(data===undefined?a:a+'|'+data)}catch(e){toast('桥接不可用: '+e)}}
function v(id){var e=document.getElementById(id);return e?(e.value||''):''}
var ALL_VERS=[],ALL_MODS=[],SEL_VER='',SEL_MOD='',ACTIVE_ACCOUNT='offline';
// Pack form values into the invoke argument as a compact JSON object.
function packLaunch(){return JSON.stringify({ver:SEL_VER||v('ver'),user:v('user'),skin:v('skin'),
  dir:v('dir'),uuid:v('uuid'),jvm:v('jvm'),account:ACTIVE_ACCOUNT,mirror:document.getElementById('mirror')?document.getElementById('mirror').checked:false})}
function askLaunch(){ask('launch|'+packLaunch())}
function askLaunchServer(){var s=v('srv').trim();if(!s){toast('请先填写服务器地址');return}ask('launch_server|'+JSON.stringify({addr:s,packed:packLaunch()}))}
function askProbe(){var s=v('srv').trim();if(!s){toast('请先填写服务器地址');return}
  var box=document.getElementById('probeBox');box.style.display='block';box.innerHTML='<span class="meta">正在连接并检测 '+s+' …</span>';
  ask('server_probe|'+JSON.stringify({addr:s}))}
function cbProbe(j){var r=jparse1(j),box=document.getElementById('probeBox');box.style.display='block';
  if(!r||!r.verdict){box.innerHTML='<span class="pv bad">检测失败</span><div class="tip">'+(r&&r.hint?r.hint:'')+'</div>';return}
  var cls=r.auth_mode==='offline'?'ok':r.auth_mode==='online'?'bad':'warn';
  var s='<div class="pv '+cls+'">'+esc(r.verdict)+'</div>';
  s+='<div class="meta">服务器 '+esc(r.address)+' · 在线 '+r.players_online+'/'+r.players_max+' · 版本 '+esc(r.version_name)+(r.protocol?' (协议 '+r.protocol+')':'')+'</div>';
  if(r.motd)s+='<div class="motd">MOTD: '+esc(r.motd.slice(0,90))+'</div>';
  if(r.secure_chat)s+='<div class="meta warn">⚠ 该服要求安全聊天签名，离线客户端可能被踢</div>';
  s+='<div class="tip">'+esc(r.hint)+'</div>';
  s+='<button class="btn" onclick="askLaunchServer()">🚀 直连进服</button>';
  box.innerHTML=s}
function jparse1(s){try{return JSON.parse(s)}catch(e){return null}}
function esc(s){return String(s==null?'':s).replace(/[&<>]/g,function(c){return {'&':'&amp;','<':'&lt;','>':'&gt;'}[c]})}
function askInstall(){ask('install|'+packLaunch())}
function askSave(){ask('save|'+packLaunch())}
function askSearch(){ask('mod_search|'+JSON.stringify({q:v('mq'),loader:v('ml'),gv:v('mv')}))}
function askYgg(){ask('ygg_login|'+JSON.stringify({server:v('ygServer'),user:v('ygUser'),pass:v('ygPass')}))}
function go(p){var b=document.querySelector('.nav button[data-p="'+p+'"]');if(b)b.click()}
function askModDownload(){ask('mod_download|'+JSON.stringify({id:SEL_MOD,dir:v('dir')}))}
function toast(m){var t=document.getElementById('toast');t.textContent=m;t.className='on';clearTimeout(t._h);t._h=setTimeout(function(){t.className=''},2800)}
document.querySelectorAll('.nav button').forEach(function(b){b.onclick=function(){
 document.querySelectorAll('.nav button').forEach(function(x){x.classList.remove('on')});b.classList.add('on');
 var p=b.dataset.p;document.querySelectorAll('.page').forEach(function(x){x.classList.remove('on')});
 document.getElementById('p-'+p).classList.add('on');document.getElementById('ttl').textContent=b.textContent.trim();
}});
function jparse(s){try{return JSON.parse(s)}catch(e){return []}}
function cbLatest(r,s){document.getElementById('rel').textContent=r||'-';document.getElementById('snap').textContent=s||'-'}
function typeCN(t){return {Release:'正式版',Snapshot:'快照',Beta:'Beta',Alpha:'Alpha',Unknown:t}[t]||t}
// Rust sends a JS array literal directly (not a JSON string) — do NOT JSON.parse here.
function cbVersions(arr){
  ALL_VERS=Array.isArray(arr)?arr:[];SEL_VER='';
  var rel='',snap='';
  ALL_VERS.forEach(function(x){if(!rel&&x[1]==='Release')rel=x[0];if(!snap&&x[1]==='Snapshot')snap=x[0]});
  cbLatest(rel,snap);
  var sel=document.getElementById('ver');sel.innerHTML='';
  ALL_VERS.forEach(function(x){var o=document.createElement('option');o.textContent=x[0];sel.appendChild(o)});
  renderVers();
}
function renderVers(){
  var f=v('filter'),tb=document.getElementById('vlist');tb.innerHTML='';
  ALL_VERS.forEach(function(x){
    if(f==='正式版'&&x[1]!=='Release')return;
    if(f==='测试版'&&x[1]==='Release')return;
    var tr=document.createElement('tr');
    tr.innerHTML='<td>'+x[0]+'</td><td>'+typeCN(x[1])+'</td><td>'+x[2]+'</td>';
    tr.onclick=function(){document.querySelectorAll('#vlist tr').forEach(function(y){y.classList.remove('sel')});tr.classList.add('sel');
      SEL_VER=x[0];var sel=document.getElementById('ver');if(sel)sel.value=x[0]};
    tr.ondblclick=function(){askInstall()};tb.appendChild(tr)});
}
function cbMods(arr){
  ALL_MODS=Array.isArray(arr)?arr:[];SEL_MOD='';
  var tb=document.getElementById('mlist');tb.innerHTML='';
  ALL_MODS.forEach(function(m){var tr=document.createElement('tr');
    tr.innerHTML='<td>'+m[1]+'</td><td>'+m[2]+'</td><td>'+m[3]+'</td>';
    tr.onclick=function(){document.querySelectorAll('#mlist tr').forEach(function(y){y.classList.remove('sel')});tr.classList.add('sel');SEL_MOD=m[0]};
    tr.ondblclick=function(){askModDownload()};tb.appendChild(tr)});
}
function cbSettings(j){var s=jparse(j);document.getElementById('dir').value=s.dir||'';document.getElementById('uuid').value=s.uuid||'';
 document.getElementById('jvm').value=s.jvm||'';document.getElementById('mirror').checked=!!s.mirror;
 document.getElementById('user').value=s.username||'';document.getElementById('skin').value=s.skin||'';}
function cbLog(l){var x=document.getElementById('log');x.textContent+=l+'\n';x.scrollTop=x.scrollHeight}
function cbStatus(s,busy){document.getElementById('status').textContent=s||'就绪';document.getElementById('bar').className=busy?'bar on':'bar';document.getElementById('launch').disabled=!!busy}
function cbProgress(pct,label){
 var bar=document.getElementById('bar');bar.className='bar on';bar.querySelector('i').style.width=pct+'%';
 var h=document.getElementById('progHint');if(h)h.textContent='下载 '+pct+'% · '+label;
 if(pct>=100){setTimeout(function(){bar.className='bar';if(h)h.textContent=''},1500)}}
function cbModStatus(s){document.getElementById('mstatus').textContent=s||''}
function cbDone(msg){toast(msg||'完成')}
var MSA_TIMER=null;
function cbAccounts(json,active){
 var a=jparse(json),sel=document.getElementById('acctSel'),tb=document.getElementById('acctList');
 sel.innerHTML='';tb.innerHTML='';
 if(!a.length){sel.innerHTML='<option>无账号</option>';return}
 a.forEach(function(x){
  var o=document.createElement('option');o.value=x.key;o.textContent=x.name+' ('+x.kind+')';sel.appendChild(o);
  var icon=x.kind==='microsoft'?'🟦':x.kind==='external'?'🟨':'⬜';
  var tr=document.createElement('tr');
  var isCur=x.key===active;
  tr.innerHTML='<td>'+icon+' '+x.kind+'</td><td>'+x.name+'</td><td>'+x.detail+'</td><td>'+(isCur?'<b style="color:var(--acc)">当前</b>':'<button class="btn act-sel" style="padding:4px 8px;font-size:11px">使用</button> <button class="btn act-del" style="padding:4px 8px;font-size:11px">删</button>')+'</td>';
  if(!isCur){
   tr.querySelector('.act-sel').onclick=function(){ask('account_select|'+JSON.stringify({key:x.key}))};
   tr.querySelector('.act-del').onclick=function(){if(confirm('删除账号 '+x.name+'?'))ask('account_remove|'+JSON.stringify({key:x.key}))};}
  tb.appendChild(tr)});
 sel.value=active;ACTIVE_ACCOUNT=active;
}
function cbAccountSelected(key){ACTIVE_ACCOUNT=key;ask('accounts_list');toast('已切换账号')}
function cbMsaCode(code,uri){
 document.getElementById('msaCode').style.display='block';
 document.getElementById('msaUserCode').textContent=code;
 document.getElementById('msaUri').textContent=uri;
 if(!MSA_TIMER){MSA_TIMER=setInterval(function(){ask('msa_login_check')},3000)}
}
function cbAccountStatus(msg){var e=document.getElementById('acctStatus');if(e)e.textContent=msg||'';
 if(msg&&(msg.indexOf('失败')>=0||msg.indexOf('成功')>=0)){if(MSA_TIMER){clearInterval(MSA_TIMER);MSA_TIMER=null}}}
function cbYggLoginOk(key){ask('account_select|'+JSON.stringify({key:key}));toast('外置登录成功')}
function onAcctChange(){ACTIVE_ACCOUNT=document.getElementById('acctSel').value;ask('account_select|'+JSON.stringify({key:ACTIVE_ACCOUNT}))}
function copyLog(){var t=document.getElementById('log').textContent;try{navigator.clipboard.writeText(t);toast('日志已复制')}catch(e){toast('复制失败, 请使用导出')}}
function exportLog(){ask('log_export')}
function cbLogFile(msg){toast(msg||'已导出')}
function cbDiag(msg){var e=document.getElementById('diagHint');if(e)e.textContent=msg||''}
function cbBrowseSkin(p){document.getElementById('skin').value=p}
function cbBrowseDir(p){document.getElementById('dir').value=p}
window.addEventListener('load',function(){setTimeout(function(){ask('init')},300)});
</script></body></html>"####;

/// Launch the modern WebView UI.
pub fn run(mut settings: GuiSettings) -> ExitCode {
    // Apply the mirror BEFORE any network access (mirror_base() caches on first
    // use). The native UI does the same; without this the WebView version list
    // always used the slow official Mojang endpoint even when BMCLAPI was on.
    portablemc::mirror::set_mirror_override(settings.mirror.then_some("bmclapi"));

    if settings.main_dir.is_empty() {
        settings.main_dir = crate::default_main_dir().to_string_lossy().to_string();
    }

    let state = Arc::new(Mutex::new(AppState { settings, ..Default::default() }));
    let st = state.clone();

    let result = web_view::builder()
        .title("EnderMC 启动器")
        .content(Content::Html(HTML))
        .size(1050, 680)
        .resizable(true)
        .debug(false)
        .user_data(())
        .invoke_handler(move |wv, arg| {
            handle_invoke(wv, arg, &st);
            Ok(())
        })
        .run();

    match result {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            ui::ui_log(&format!("WebView 运行失败: {}", e));
            ExitCode::FAILURE
        }
    }
}

fn eval(wv: &mut WebView<()>, js: &str) {
    let _ = wv.eval(js);
}

/// Evaluate JS from a background thread (Handle::dispatch).
fn eval_bg(h: &Handle<()>, js: String) {
    let _ = h.dispatch(move |wv| { let _ = wv.eval(&js); Ok(()) });
}

/// On-disk cache of the version list (name, channel, release date). Lets the
/// UI show a full list instantly on startup, then silently refresh in the
/// background — avoiding the multi-second Mojang request on every launch.
fn versions_cache_path(state: &AppState) -> PathBuf {
    PathBuf::from(&state.settings.main_dir).join("versions_cache.json")
}

fn load_versions_cache(path: &PathBuf) -> Option<Vec<(String, String, String)>> {
    let data = std::fs::read(path).ok()?;
    serde_json::from_slice(&data).ok()
}

/// A cache younger than 6 hours is considered fresh enough to skip the network
/// entirely — the version manifest rarely changes more than once a day.
fn cache_is_fresh(path: &PathBuf) -> bool {
    const MAX_AGE_SECS: u64 = 6 * 3600;
    let Ok(meta) = std::fs::metadata(path) else { return false };
    let Ok(modified) = meta.modified() else { return false };
    match modified.elapsed() {
        Ok(age) => age.as_secs() < MAX_AGE_SECS,
        Err(_) => false, // clock skew / from the future: treat as stale
    }
}

fn save_versions_cache(path: &PathBuf, rows: &[(String, String, String)]) {
    if let Ok(json) = serde_json::to_vec(rows) {
        let _ = std::fs::write(path, json);
    }
}

/// Build the JS that feeds the version rows into the page.
fn versions_js(rows: &[(String, String, String)], status: &str) -> String {
    let mut js = String::from("cbVersions([");
    for (i, (n, c, d)) in rows.iter().enumerate() {
        if i > 0 { js.push(','); }
        js.push_str(&format!("[{},{},{}]", js_string(n), js_string(c), js_string(d)));
    }
    js.push_str("]);cbStatus(");
    js.push_str(&js_string(status));
    js.push_str(",false)");
    js
}

/// Scan recent log lines for common crash signatures and return a hint.
fn diagnose_crash() -> Option<String> {
    let lines = LOG_BUFFER.lock().unwrap();
    let text = lines.iter().rev().take(120).cloned().collect::<Vec<_>>().join("\n");
    let checks: &[(&str, &str)] = &[
        ("OutOfMemoryError", "内存不足: 尝试在设置里降低 JVM 内存(如 -Xmx2G), 或关闭其他程序。"),
        ("Could not reserve enough space", "JVM 内存分配失败: 降低 -Xmx 值, 或切换到 64 位 Java。"),
        ("UnsupportedClassVersionError", "Java 版本不兼容: 该版本需要更高版本的 Java, 换用新版本 JDK。"),
        ("NoClassDefFoundError", "缺少依赖库: 游戏文件可能损坏, 删除 versions 中对应版本后重新安装。"),
        ("NullPointerException", "游戏内部错误: 通常是 Mod 冲突或版本不匹配, 尝试移除最近添加的 Mod。"),
        ("MixinApplyError", "Mod 冲突: 两个 Mod 的 Mixin 冲突, 逐个排查最近添加的 Mod。"),
        ("DuplicateModsFoundException", "重复的 Mod: mods 目录中有同名 Mod, 删除重复项。"),
        ("Failed to load mod", "Mod 加载失败: 检查 Mod 与游戏版本/加载器是否匹配。"),
        ("Exit code: -1", "游戏异常退出: 查看上方日志末尾的详细错误。"),
        ("auth", "认证失败: 确认账号有效, 或切换账号重试。"),
    ];
    for (pattern, hint) in checks {
        if text.to_lowercase().contains(&pattern.to_lowercase()) {
            return Some(hint.to_string());
        }
    }
    // Non-zero exit code detected.
    if let Some(line) = lines.iter().rev().find(|l| l.contains("游戏已退出 (代码 ")) {
        if !line.contains("(代码 0)") {
            return Some(format!("游戏非正常退出: {}。可点「导出到文件」保存完整日志排查。", line));
        }
    }
    None
}

/// Serialize the account list + active key into a JS call.
fn accounts_js(state: &AppState) -> String {
    let main_dir = PathBuf::from(&state.settings.main_dir);
    let list = crate::accounts::list_accounts(&main_dir);
    let json = serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_string());
    let active = if state.settings.active_account.is_empty() {
        "offline".to_string()
    } else {
        state.settings.active_account.clone()
    };
    format!("cbAccounts({}, {})", js_string(&json), js_string(&active))
}

/// Persist the current settings (including active account) to disk.
fn persist_settings(state: &AppState) {
    let path = PathBuf::from(&state.settings.main_dir).join("endermc_gui.json");
    if let Some(parent) = path.parent() { let _ = std::fs::create_dir_all(parent); }
    if let Ok(json) = serde_json::to_vec_pretty(&state.settings) {
        let _ = std::fs::write(path, json);
    }
}

fn handle_invoke(wv: &mut WebView<()>, arg: &str, state: &Arc<Mutex<AppState>>) {
    let (cmd, data) = match arg.split_once('|') {
        Some((a, b)) => (a, b),
        None => (arg, ""),
    };

    match cmd {
        "init" => {
            // Capture the WebView handle on first invoke so the log sink can
            // forward launcher output; flush anything buffered before now.
            {
                *wv_handle_slot().lock().unwrap() = Some(wv.handle());
                install_log_sink();
                let buffered: Vec<String> = LOG_BUFFER.lock().unwrap().clone();
                for line in buffered {
                    let js = format!("cbLog({})", js_string(&line));
                    eval(wv, &js);
                }
            }
            let json = {
                let s = state.lock().unwrap();
                serde_json::to_string(&s.settings).unwrap_or_default()
            };
            eval(wv, &format!("cbSettings({})", js_string(&json)));
            {
                let a = { let s = state.lock().unwrap(); accounts_js(&s) };
                eval(wv, &a);
            }
            // Instantly show cached versions, then refresh silently in the
            // background. Launch button stays enabled while updating.
            let (cache_path, cached) = {
                let s = state.lock().unwrap();
                (versions_cache_path(&s), load_versions_cache(&versions_cache_path(&s)))
            };
            let has_cache = cached.is_some();
            let fresh = cache_is_fresh(&cache_path);
            if let Some(rows) = cached {
                let label = if fresh { "版本列表(缓存)" } else { "版本列表(缓存·更新中)" };
                eval(wv, &versions_js(&rows, label));
                state.lock().unwrap().versions = rows;
            } else {
                eval(wv, "cbStatus('正在获取版本列表…',false)");
            }
            // Fresh cache: skip the network entirely for an instant launch.
            if fresh { return; }
            let h = wv.handle();
            std::thread::spawn(move || {
                let handler = progress::ProgressHandler::new(false);
                match portablemc::moj::Manifest::request(handler) {
                    Ok(m) => {
                        let mut rows: Vec<(String, String, String)> = m.iter()
                            .map(|v| (v.name().to_string(), format!("{:?}", v.channel()),
                                      v.release_time().to_string()))
                            .collect();
                        rows.reverse();
                        save_versions_cache(&cache_path, &rows);
                        let status = if has_cache {
                            format!("版本已更新({} 个)", rows.len())
                        } else {
                            format!("版本列表已加载({} 个)", rows.len())
                        };
                        eval_bg(&h, versions_js(&rows, &status));
                    }
                    Err(e) => {
                        let msg = if has_cache {
                            format!("更新失败(显示缓存): {}", e)
                        } else {
                            format!("获取失败: {}", e)
                        };
                        eval_bg(&h, format!("cbStatus({},false)", js_string(&msg)));
                    }
                }
            });
        }
        "refresh" => {
            // Show cached list immediately (unless already shown by init).
            let cache_path = {
                let s = state.lock().unwrap();
                versions_cache_path(&s)
            };
            if let Some(rows) = load_versions_cache(&cache_path) {
                let js = versions_js(&rows, "版本列表(缓存)");
                eval(wv, &js);
                let mut st = state.lock().unwrap();
                st.versions = rows;
            }
            let h = wv.handle();
            std::thread::spawn(move || {
                let handler = progress::ProgressHandler::new(false);
                match portablemc::moj::Manifest::request(handler) {
                    Ok(m) => {
                        let mut rows: Vec<(String, String, String)> = m.iter()
                            .map(|v| (v.name().to_string(), format!("{:?}", v.channel()),
                                      v.release_time().to_string()))
                            .collect();
                        rows.reverse();
                        save_versions_cache(&cache_path, &rows);
                        eval_bg(&h, versions_js(&rows, "版本列表已更新"));
                    }
                    Err(e) => {
                        eval_bg(&h, format!("cbStatus({},false)", js_string(&format!("获取失败: {}", e))));
                    }
                }
            });
        }
        "filter" => {
            // Filtering is applied visually; status feedback is enough here.
            eval(wv, "cbStatus('已切换筛选',false)");
        }
        "accounts_list" => {
            let js = {
                let s = state.lock().unwrap();
                accounts_js(&s)
            };
            eval(wv, &js);
        }
        "account_select" => {
            let j: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
            let key = field(&j, "key");
            {
                let mut s = state.lock().unwrap();
                s.settings.active_account = key.clone();
                persist_settings(&s);
            }
            eval(wv, &format!("cbAccountSelected({})", js_string(&key)));
        }
        "account_remove" => {
            let j: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
            let key = field(&j, "key");
            let result = {
                let s = state.lock().unwrap();
                let dir = PathBuf::from(&s.settings.main_dir);
                crate::accounts::remove_account(&dir, &key)
            };
            let js = {
                let s = state.lock().unwrap();
                accounts_js(&s)
            };
            match result {
                Ok(_) => eval(wv, &format!("{};cbDone('账号已删除')", js)),
                Err(e) => eval(wv, &format!("cbDone({})", js_string(&format!("删除失败: {}", e)))),
            }
        }
        "ygg_login" => {
            // External (Yggdrasil) login: server + username + password.
            let j: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
            let server = field(&j, "server");
            let username = field(&j, "user");
            let password = field(&j, "pass");
            let main_dir = {
                let s = state.lock().unwrap();
                PathBuf::from(&s.settings.main_dir)
            };
            eval(wv, "cbAccountStatus('正在登录外置账号…')");
            let h = wv.handle();
            std::thread::spawn(move || {
                let api_root = crate::ygg::resolve_api_root(&server);
                let store_file = crate::accounts::ygg_store_path(&main_dir);
                let (bootstrap, _) = crate::session::Store::load(&store_file)
                    .map_err(|e| format!("读取账号数据失败: {e}")).unwrap_or_else(|_| (crate::session::Store{ client_token: uuid::Uuid::new_v4().to_string(), accounts: vec![] }, store_file.clone()));
                let client = crate::ygg::Client::new(api_root.clone(), bootstrap.client_token);
                let store_file = crate::accounts::ygg_store_path(&main_dir);
                let result = (|| -> Result<String, String> {
                    let (mut store, _) = crate::session::Store::load(&store_file)
                        .map_err(|e| format!("读取账号数据失败: {e}"))?;
                    let acc = crate::launcher::authenticate_yggdrasil(
                        &client, &mut store, Some(&username), Some(&password), &store_file)
                        .map_err(|e| if e.server_side {
                            "账号或密码错误, 或账号未绑定 Minecraft 档案".to_string()
                        } else {
                            format!("网络错误: {e}")
                        })?;
                    Ok(format!("ygg:{}|{}", acc.api_root, acc.name))
                })();
                match result {
                    Ok(key) => eval_bg(&h, format!("cbAccountStatus('');cbYggLoginOk({})", js_string(&key))),
                    Err(e) => eval_bg(&h, format!("cbAccountStatus({})", js_string(&format!("登录失败: {e}", e=e)))),
                }
            });
        }
        "msa_login_start" => {
            let main_dir = {
                let s = state.lock().unwrap();
                PathBuf::from(&s.settings.main_dir)
            };
            match crate::accounts::begin_msa_login(&main_dir) {
                Ok((code, uri)) => {
                    eval(wv, &format!("cbMsaCode({}, {})", js_string(&code), js_string(&uri)));
                    eval(wv, "cbAccountStatus('请在浏览器中完成登录…')");
                }
                Err(e) => eval(wv, &format!("cbAccountStatus({})", js_string(&format!("启动登录失败: {}", e)))),
            }
        }
        "msa_login_check" => {
            let (in_progress, code, uri, result) = crate::accounts::msa_login_status();
            if let Some((ok, msg)) = result {
                if ok {
                    let js = { let s = state.lock().unwrap(); accounts_js(&s) };
                    eval(wv, &format!("{};cbAccountStatus('');cbDone({})", js, js_string(&msg)));
                } else {
                    eval(wv, &format!("cbAccountStatus({})", js_string(&msg)));
                }
            } else {
                // Still waiting — refresh the code display in case it changed.
                if !code.is_empty() {
                    eval(wv, &format!("cbMsaCode({}, {})", js_string(&code), js_string(&uri)));
                }
                let _ = in_progress;
            }
        }
        "launch" => {
            let j: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
            let ver = field(&j, "ver");
            let user = field(&j, "user");
            let skin = field(&j, "skin");
            let params = make_params_direct(&j, &ver, &user, &skin, false);
            eval(wv, "cbStatus('正在启动…',true)");
            let h = wv.handle();
            std::thread::spawn(move || {
                let result = launcher::start_game(params);
                let diag = diagnose_crash().map(|d| format!("cbDiag({})", js_string(&d))).unwrap_or_default();
                match result {
                    Ok(_) => eval_bg(&h, format!("cbStatus('已启动',false);cbDone('游戏已启动');{}", diag)),
                    Err(e) => eval_bg(&h, format!("cbStatus('启动失败',false);cbDone({});{}", js_string(&e.to_string()), diag)),
                }
            });
        }
        "server_probe" => {
            let j: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
            let addr = field(&j, "addr");
            let h = wv.handle();
            std::thread::spawn(move || {
                match crate::server_probe::probe(&addr) {
                    Ok(r) => {
                        let json = serde_json::to_string(&r).unwrap_or_default();
                        eval_bg(&h, format!("cbProbe({})", js_string(&json)));
                    }
                    Err(e) => {
                        let json = format!("{{\"hint\":{}}}", js_string(&e));
                        eval_bg(&h, format!("cbProbe({})", js_string(&json)));
                    }
                }
            });
        }
        "launch_server" => {
            let j: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
            let addr = field(&j, "addr");
            let packed: serde_json::Value = serde_json::from_str(&field(&j, "packed"))
                .unwrap_or_default();
            let ver = field(&packed, "ver");
            let user = field(&packed, "user");
            let skin = field(&packed, "skin");
            let params = make_params_server(&packed, &ver, &user, &skin, &addr);
            ui::log(format!("直连服务器: {}", addr));
            eval(wv, "cbStatus('正在启动并直连…',true)");
            let h = wv.handle();
            std::thread::spawn(move || {
                let result = launcher::start_game(params);
                let diag = diagnose_crash().map(|d| format!("cbDiag({})", js_string(&d))).unwrap_or_default();
                match result {
                    Ok(_) => eval_bg(&h, format!("cbStatus('已启动',false);cbDone('游戏已启动(直连)');{}", diag)),
                    Err(e) => eval_bg(&h, format!("cbStatus('启动失败',false);cbDone({});{}", js_string(&e.to_string()), diag)),
                }
            });
        }
        "install" => {
            let j: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
            let ver = field(&j, "ver");
            let user = field(&j, "user");
            let skin = field(&j, "skin");
            let params = make_params_direct(&j, &ver, &user, &skin, true);
            eval(wv, "cbStatus('正在安装版本…',true)");
            let h = wv.handle();
            std::thread::spawn(move || {
                match launcher::start_game(params) {
                    Ok(_) => eval_bg(&h, "cbStatus('安装完成',false);cbDone('版本安装完成')".to_string()),
                    Err(e) => eval_bg(&h, format!("cbStatus('安装失败',false);cbDone({})", js_string(&e.to_string()))),
                }
            });
        }
        "save" => {
            let j: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
            let dir = field(&j, "dir");
            let uuid = field(&j, "uuid");
            let jvm = field(&j, "jvm");
            let mirror = j.get("mirror").and_then(|v| v.as_bool()).unwrap_or(false);
            let username = field(&j, "user");
            let skin = field(&j, "skin");
            let account = field(&j, "account");
            let mut s = state.lock().unwrap();
            if !account.is_empty() { s.settings.active_account = account; }
            s.settings.main_dir = dir;
            s.settings.uuid = uuid;
            s.settings.jvm_args = jvm;
            s.settings.mirror = mirror;
            s.settings.username = username;
            s.settings.skin = skin;
            let path = PathBuf::from(&s.settings.main_dir).join("endermc_gui.json");
            if let Some(parent) = path.parent() { let _ = std::fs::create_dir_all(parent); }
            match serde_json::to_vec_pretty(&s.settings) {
                Ok(json) => {
                    match std::fs::write(&path, json) {
                        Ok(_) => eval(wv, "cbDone('设置已保存')"),
                        Err(e) => eval(wv, &format!("cbDone({})", js_string(&format!("保存失败: {}", e)))),
                    }
                }
                Err(e) => eval(wv, &format!("cbDone({})", js_string(&format!("保存失败: {}", e)))),
            }
        }
        "mod_search" => {
            let j: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
            let q = field(&j, "q");
            let loader = field(&j, "loader");
            let gv = field(&j, "gv");
            eval(wv, "cbModStatus('搜索中…')");
            let h = wv.handle();
            std::thread::spawn(move || {
                match modrinth::search(&q, Some(&loader), Some(&gv), 30) {
                    Ok(hits) => {
                        let mut js = String::from("cbMods([");
                        for (i, m) in hits.iter().enumerate() {
                            if i > 0 { js.push(','); }
                            let desc: String = m.description.chars().take(60).collect();
                            js.push_str(&format!("[{},{},{},{}]", js_string(&m.project_id),
                                js_string(&m.title), js_string(&desc), js_string(&m.downloads.to_string())));
                        }
                        js.push_str("]);cbModStatus('')");
                        eval_bg(&h, js);
                    }
                    Err(e) => eval_bg(&h, format!("cbModStatus({})", js_string(&e.to_string()))),
                }
            });
        }
        "mod_download" => {
            let j: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
            let id = field(&j, "id");
            let dir = field(&j, "dir");
            if id.is_empty() {
                eval(wv, "cbModStatus('请先在搜索结果中选中一个 Mod')");
            } else {
                let mods_dir = {
                    let s = state.lock().unwrap();
                    let base = if dir.is_empty() { s.settings.main_dir.clone() } else { dir };
                    PathBuf::from(base).join("mods")
                };
                eval(wv, "cbModStatus('正在下载 Mod…')");
                let h = wv.handle();
                std::thread::spawn(move || {
                    let result = modrinth::versions(&id, None, None, 1).and_then(|vs| {
                        let v = vs.into_iter().next().ok_or_else(|| "没有可用版本".to_string())?;
                        modrinth::download_version(&v, &mods_dir)
                    });
                    match result {
                        Ok(path) => eval_bg(&h, format!("cbModStatus('已下载: {}')", js_string(&path.to_string_lossy()))),
                        Err(e) => eval_bg(&h, format!("cbModStatus({})", js_string(&format!("下载失败: {}", e)))),
                    }
                });
            }
        }
        "mod_folder" => {
            let dir = {
                let s = state.lock().unwrap();
                PathBuf::from(&s.settings.main_dir).join("mods")
            };
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::process::Command::new("explorer").arg(&dir).spawn();
        }
        "log_clear" => {
            LOG_BUFFER.lock().unwrap().clear();
            eval(wv, "document.getElementById('log').textContent='';cbDiag('')");
        }
        "log_export" => {
            let dir = {
                let s = state.lock().unwrap();
                PathBuf::from(&s.settings.main_dir)
            };
            let lines = LOG_BUFFER.lock().unwrap().clone();
            let path = dir.join(format!("endermc_log_{}.txt",
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs()).unwrap_or(0)));
            match std::fs::write(&path, lines.join("\n")) {
                Ok(_) => eval(wv, &format!("cbLogFile({})", js_string(&format!("日志已导出: {}", path.display())))),
                Err(e) => eval(wv, &format!("cbLogFile({})", js_string(&format!("导出失败: {}", e)))),
            }
        }
        "browse_skin" | "browse_dir" => {
            eval(wv, "cbDone('请直接在输入框中填写路径')");
        }
        _ => {}
    }
}

fn field(j: &serde_json::Value, key: &str) -> String {
    j.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

fn make_params_direct(j: &serde_json::Value, version: &str, username: &str, skin: &str, install_only: bool) -> StartParams {
    let uuid_s = field(j, "uuid");
    let uuid = if uuid_s.is_empty() { None } else { uuid_s.parse().ok() };
    let dir = field(j, "dir");
    let main_dir = if dir.is_empty() {
        crate::default_main_dir()
    } else {
        PathBuf::from(&dir)
    };
    StartParams {
        main_dir,
        mc_dir: None,
        version: version.to_string(),
        username: Some(username.to_string()),
        auth_server: None,
        auth_password: None,
        uuid,
        skin: if skin.is_empty() { None } else { Some(PathBuf::from(skin)) },
        active_account: {
            let a = field(j, "account");
            if a.is_empty() { None } else { Some(a) }
        },
        jvm: None,
        jvm_args: field(j, "jvm").split_whitespace().map(|s| s.to_string()).collect(),
        width: None,
        height: None,
        server: None,
        demo: false,
        dry: false,
        install_only,
        quiet: false,
        verbose: 0,
    }
}

/// Same as make_params_direct but with a server address for quick-play.
fn make_params_server(j: &serde_json::Value, version: &str, username: &str,
                      skin: &str, server: &str) -> StartParams {
    let mut p = make_params_direct(j, version, username, skin, false);
    if !server.trim().is_empty() { p.server = Some(server.trim().to_string()); }
    p
}
