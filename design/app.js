const {icon,board,ram,strip,keyboard} = window.art;
const state = window.guiState = {
  live:window.mdcDesktop===true, board:null,
  fanMode:'标准', admin:true, synced:[true,true,true], cherrySynced:true,
  effect:'彩虹', brightness:85, color:'#ff2439', speed:50
};
const screens = {home:['控制面板','home'],fan:['风扇调节','fan'],lighting:['灯效 & Aura Sync','lighting'],cherry:['CHERRY 键盘','keyboard']};
const $ = selector => document.querySelector(selector);
const root = $('#screen');
const modes = ['安静','标准','加速','全速','自定义'];
const effects = ['恒亮','呼吸','闪烁','彩色循环','彩虹','关闭'];
const devices = [
  ['主板','TX GAMING B860M WIFI',board],
  ['内存','XPG LANCER BLADE RGB',ram],
  ['灯带','Addressable LED Strip',strip],
  ['键盘','CHERRY MX 1.1 TKL',keyboard]
];
const synced = () => [...state.synced,state.cherrySynced];
const heading = title => `<h2 class="section-label">${title}</h2>`;
const link = (page,text) => `<button class="text-link" data-page="${page}">${text}${icon('go',15)}</button>`;
const navItem = id => `<button data-page="${id}" title="${screens[id][0]}">${icon(screens[id][1])}<span>${screens[id][0]}</span></button>`;
$('nav').innerHTML = navItem('home')+`<div class="nav-title">硬件管理</div>`+navItem('fan')+navItem('lighting')+`<div class="nav-title">外设</div>`+navItem('cherry');
$('#collapse').innerHTML = icon('menu');
$('#settings').innerHTML = icon('settings')+'<span>采集设置</span>';
$('#fullscreen').innerHTML = icon('expand',16);
$('#collapse').onclick = () => document.body.classList.toggle('collapsed');
$('#settings').onclick = () => $('#preferences').showModal();
$('#fullscreen').onclick = () => document.fullscreenElement ? document.exitFullscreen() : document.documentElement.requestFullscreen();
$('#preferences').onchange = e => {state.admin = e.target.value==='admin'; render();};
window.navigate = page => {if(location.hash === '#'+page) render(); else location.hash=page;};
window.addEventListener('hashchange',render);
document.addEventListener('click',e=>{
  const page=e.target.closest('[data-page]')?.dataset.page;
  if(page) window.navigate(page);
});
function render() {
  const page=location.hash.slice(1) || 'home';
  const renderPage = {home:dashboard, fan:window.renderFan, lighting:syncPage, effects:effectPage, cherry:window.renderCherry};
  $('nav').querySelectorAll('button').forEach(b=>b.classList.toggle('current', b.dataset.page === (page==='effects'?'lighting':page)));
  root.replaceChildren();
  root.className='';
  root.onclick=null;
  root.oninput=null;
  $('main').scrollTop=0;
  document.title = (screens[page]?.[0] || 'Aura 灯效') + ' · MyDeviceCenter';
  (Object.hasOwn(renderPage,page) ? renderPage[page] : dashboard)(root);
}
function group(title,rows) {
  return `<div class="metric-group"><h3>${title}</h3>${rows.map(([label,value,unit,percent])=>`<div class="metric">
    <span>${label}</span><strong>${value ?? '—'} <small>${value==null?'':unit}</small></strong>
    ${percent!=null?`<i><b style="width:${percent}%"></b></i>`:''}
  </div>`).join('')}</div>`;
}
function dashboard() {
  const admin = v=>state.admin?v:null;
  root.className='dashboard';
  root.innerHTML=`
    <div class="page-top"><h1>控制面板</h1><button class="sample-choice">${icon('info',16)}${state.admin?'管理员快照':'普通权限快照'}</button></div>
    <div class="dash-layout">
      <div class="systems">
        <div class="board-hero">
          ${board()}
          <h2>TX GAMING B860M WIFI</h2>
          <p>Intel® Core™ Ultra 7 265K</p>
          <p>DDR5 64 GB · 6400 MT/s <span>|</span> BIOS 3011</p>
        </div>
        <div class="device-area">
          <div class="section-row">${heading('已连接的外设')}${link('lighting','同步设备')}</div>
          <button class="keyboard-entry" data-page="cherry">
            ${keyboard()}<div><b>CHERRY MX 1.1 TKL</b><span>${state.cherrySynced?'已加入灯效同步':'独立灯效'}</span></div>${icon('go',18)}
          </button>
        </div>
      </div>
      <div class="monitor">
        <div class="section-row">${heading('系统监控')}<span class="gpu-model">NVIDIA GeForce RTX 5060 Ti</span></div>
        <div class="metrics">
        ${state.live ? '' : [
        group('频率',[['CPU',3900,'MHz',65],['GPU',1185,'MHz',40],['内存',3200,'MHz',80]]),
        group('温度',[['CPU Core',admin(48),'°C',admin(48)],['CPU Package',admin(51),'°C',admin(51)],['GPU',39,'°C',39]]),
        group('使用率',[['CPU',6.4,'%'],['GPU',4,'%'],['内存',33.5,'%'],['磁盘 (C:)',24.4,'%']]),
        group('风扇',[['Fan #1',admin(753),'RPM'],['Fan #2',admin(941),'RPM'],['Fan #3',admin(753),'RPM'],['GPU Fan',0,'RPM']]),
        group('电压',[['Vcore',admin('1.248'),'V'],['AVCC',admin('3.392'),'V'],['+3.3V',admin('3.360'),'V'],['3V Standby',admin('3.392'),'V']])].join('')}
        </div>
        <div class="mode-area">
          <div class="section-row">${heading('风扇模式')}${link('fan','调节曲线')}</div>
          <div class="mode-picker">${modes.map((m,i)=>`<button aria-pressed="${m===state.fanMode}" data-preset="${m}">${icon(['quiet','normal','fast','full','tune'][i],34)}${m}</button>`).join('')}</div>
        </div>
      </div>
    </div>`;
  $('.sample-choice').onclick=()=>$('#preferences').showModal();
  if(state.live) window.updateDesktop();
  root.querySelectorAll('[data-preset]').forEach(b=>b.onclick=()=>{
    state.fanMode=b.dataset.preset;
    if(state.fanMode==='自定义') window.navigate('fan');
    else dashboard();
  });
  paint();
}
function tabs(active) {
  return `<h1>灯效 & Aura Sync</h1><div class="light-tabs">
    <button data-page="lighting" aria-pressed="${active==='sync'}">同步设备</button>
    <button data-page="effects" aria-pressed="${active==='effects'}">Aura 灯效</button>
    <button data-page="cherry">CHERRY 键盘 ${icon('go',14)}</button></div>`;
}
function syncPage() {
  root.className='lights';
  root.innerHTML=tabs('sync')+`
    <div class="section-row">${heading('选择同步设备')}<span class="sync-count">已选 ${synced().filter(Boolean).length} / 4</span></div>
    <div class="sync-toolbar"><label><input type="checkbox" id="all-devices"> 全选</label>${link('effects','设置同步灯效')}</div>
    <div class="device-grid">
      ${devices.map(([kind,model,draw],i)=>`<button class="sync-device" data-device="${i}" aria-pressed="${synced()[i]}">
        <div class="device-check"><i>${icon('check',15)}</i>${kind}</div>
        <div class="device-drawing">${draw()}</div>
        <span>${model}</span><div class="led-bar"></div>
      </button>`).join('')}
    </div>
    <div class="light-footer"><div>${heading('同步灯效')}<p>${state.effect} · 亮度 ${state.brightness}%</p></div>${link('effects','调整灯效')}</div>
    <div class="light-footer"><div>${heading('CHERRY MX 1.1 TKL')}<p>${state.cherrySynced?'跟随同步灯效':'使用独立灯效'} · 可单独编辑 87 键配色</p></div>${link('cherry','键盘设置')}</div>`;
  const all = $('#all-devices');
  all.checked = synced().every(Boolean);
  all.indeterminate = !all.checked && synced().some(Boolean);
  all.onchange = ()=>{state.synced.fill(all.checked);state.cherrySynced=all.checked;syncPage();};
  root.querySelectorAll('[data-device]').forEach(b=>b.onclick=()=>{
    const i=Number(b.dataset.device);
    if(i===3)state.cherrySynced=!state.cherrySynced;
    else state.synced[i]=!state.synced[i];
    syncPage();
  });
  if(state.live) window.updateDesktop();
  paint();
}
function effectPage() {
  root.className='lights';
  const dynamic = !['恒亮','关闭'].includes(state.effect);
  const colored = ['恒亮','呼吸','闪烁'].includes(state.effect);
  root.innerHTML=tabs('effects')+`
   <div class="effect-layout">
    <div>${heading('基本灯效')}
      <div class="effect-picker">${effects.map((e,i)=>`<button data-effect="${e}" aria-pressed="${state.effect===e}">${icon(['solid','pulse','flash','cycle','rainbow','off'][i],54)}${e}</button>`).join('')}</div>
      <div class="section-row">${heading('同步预览')}${link('lighting','选择设备')}</div>
      <div class="effect-devices">${devices.map(([type,,draw],i)=>synced()[i]?`<div>${draw()}<span>${type}</span><div class="led-bar"></div></div>`:'').join('')||'<p>尚未选择同步设备</p>'}</div>
    </div>
    <div class="inspector"><div class="section-row"><h2>${state.effect}</h2><button id="reset">恢复默认值</button></div>
      ${colored?`<div class="swatches">${['#ff2439','#ff8619','#ffd400','#3ff5ae','#12e1ed','#4966ff','#bc43fe','#ffffff'].map(c=>`<button style="background:${c}" aria-label="${c}" data-color="${c}"></button>`).join('')}</div>
      <button class="color-field" id="tone" title="自定义颜色" aria-haspopup="dialog"><i style="background:${state.color}"></i><span>${state.color.toUpperCase()}</span></button>`:''}
      ${state.effect!=='关闭'?slider('brightness','亮度'):''}${dynamic?slider('speed','速度'):''}
      <p>已选 ${synced().filter(Boolean).length} 台设备 · 仅预览灯效</p>
    </div>
   </div>`;
  root.querySelectorAll('[data-effect]').forEach(b=>b.onclick=()=>{state.effect=b.dataset.effect;effectPage();});
  root.querySelectorAll('[data-color]').forEach(b=>b.onclick=()=>{state.color=b.dataset.color;effectPage();});
  if (colored) $('#tone').onclick=()=>window.openColorPicker(state.color, color=>{
    state.color=color;
    effectPage();
    $('#tone').focus({preventScroll:true});
  });
  $('#reset').onclick=()=>{Object.assign(state,{color:'#ff2439',brightness:85,speed:50,effect:'彩虹'});effectPage();};
  root.oninput=e=>{
    const el=e.target;
    if(el.type==='range'){state[el.id]=Number(el.value);el.previousElementSibling.textContent=el.value+'%';}
    paint();
  };
  paint();
}
function slider(id,name) {
  return `<label class="light-slider">${name}<output>${state[id]}%</output><input type="range" id="${id}" min="0" max="100" value="${state[id]}"></label>`;
}
function paint() {
  root.querySelectorAll('.light-slider input').forEach(el=>el.style.setProperty('--fill',el.value+'%'));
  root.dataset.glow=state.effect;
  root.style.setProperty('--tone',state.color);
  root.style.setProperty('--power',state.brightness/100);
  root.style.setProperty('--tempo',`${5-0.046*state.speed}s`);
  root.querySelectorAll('.mini-keyboard').forEach(el=>el.classList.toggle('linked',state.cherrySynced));
}
if (!state.live) render();
