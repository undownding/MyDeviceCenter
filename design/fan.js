(() => {
  const sampleSpeeds = [753, 941, 753, 0, 0, 0, 0];
  const temperatures = [25, 35, 45, 55, 65, 72, 75, 100];
  const presets = {
    安静: [15, 18, 23, 29, 42, 55, 75, 100],
    标准: [20, 26, 34, 45, 60, 80, 100, 100],
    加速: [30, 36, 47, 64, 80, 96, 100, 100],
    全速: Array(8).fill(100),
  };
  const profiles = Object.keys(presets).concat('自定义');
  const wind = [
    'M4 17h22a5 5 0 1 0-5-5M10 23h9a4 4 0 1 1-4 4',
    'M5 18h26a4 4 0 1 0-4-4M12 12h6a4 4 0 1 0-4-4M10 24h15a5 5 0 1 1-5 5',
    'M3 18h29a4 4 0 1 0-4-4M8 12h11a4 4 0 1 0-4-4M5 24h22a5 5 0 1 1-5 5M7 30h8',
    'M3 6h34M5 11h28M8 16h22M11 21h15M15 26h8M18 31h2',
    'M7 5v9m0 6v12M20 5v15m0 6v6M33 5v4m0 6v17M4 14h6v6H4zM17 20h6v6h-6zM30 9h6v6h-6z',
  ];
  const rotor = `<svg class="fp-rotor" viewBox="0 0 64 64" aria-hidden="true">
    <circle cx="32" cy="32" r="29" fill="none" stroke="currentColor" stroke-width="1.4"/>
    <g fill="currentColor">${Array.from({length: 7}, (_, i) =>
      `<path transform="rotate(${i * 360/7} 32 32)" d="M27 25C20 19 20 10 28 7Q34 5 40 8C35 12 32 18 34 24A9 9 0 0 0 27 25Z"/>`).join('')}
    <circle cx="32" cy="32" r="6"/></g></svg>`;

  function clonePreset(name) {
    return temperatures.map((t, i) => [t, presets[name][i]]);
  }
  function fresh() {
    return { curve: clonePreset('标准'), fixed: false, duty: 45, rise: 2, fall: 4 };
  }
  let channels = sampleSpeeds.map(fresh);
  let selected = 0;
  let point = 3;
  const clamp = (n, lo, hi) => Math.min(hi, Math.max(lo, n));

  function readings(state) {
    if (!state.live) {
      return state.admin === false
        ? { speeds: [], temp: null, chip: '普通权限 · 暂无转速读数' }
        : { speeds: sampleSpeeds, temp: 51, chip: 'Nuvoton NCT6701D' };
    }
    const sensors = state.board?.sensors?.Ok;
    const speeds = [];
    let chip;
    for (const channel of sensors?.channels ?? []) {
      if (channel.unit !== 'RPM') continue;
      const match = channel.id.match(/\/fan\/(\d+)$/);
      if (!match || !Number.isFinite(channel.value)) continue;
      speeds[Number(match[1])] = Math.round(channel.value);
      chip ||= channel.chip;
    }
    const temp = sensors?.cpu_package_c;
    return { speeds, temp: Number.isFinite(temp) ? temp : null, chip: chip || '—' };
  }

  function interpolate(points, temp) {
    if (temp === null) return null;
    const upper = points.findIndex(([t]) => t >= temp);
    if (upper < 0) return points.at(-1)[1];
    if (upper === 0) return points[0][1];
    const [a,b] = points[upper-1], [c,d] = points[upper];
    return b + (temp-a) / (c-a) * (d-b);
  }

  window.refreshFanReadings = () => {};
  window.renderFan = function(root) {
    const state = window.guiState;
    if (!profiles.includes(state.fanMode)) state.fanMode = '标准';
    const $ = sel => root.querySelector(sel);
    const $$ = sel => [...root.querySelectorAll(sel)];
    const fan = () => channels[selected];
    const curve = () => presets[state.fanMode] ? clonePreset(state.fanMode) : fan().curve;
    const fixed = () => state.fanMode === '自定义' && fan().fixed;
    const slider = (key, label, min, max, step) => `
      <label class="fp-slider" data-control="${key}">
        <span>${label}<output></output></span>
        <input aria-label="${label}" data-slider="${key}" type="range" min="${min}" max="${max}" step="${step}">
        <span class="fp-limits">${min === 0 ? '立即' : min + '%'}<span>${max}${key === 'duty' ? '%' : ' s'}</span></span>
      </label>`;
    const ticks = Array.from({length: 11}, (_, i) => i * 10);
    root.innerHTML = `
      <div class="fan-page">
        <div class="fp-heading">
          <h1>风扇调节</h1>
          <span class="fp-hint">${state.live ? '<span class="fp-policy"></span>' : ''}<svg width="17" height="17" viewBox="0 0 20 20" fill="none" stroke="currentColor">
            <path d="M1 10Q10-3 19 10Q10 23 1 10Z"/><circle cx="10" cy="10" r="3"/></svg>仅预览，不写入硬件</span>
        </div>
        <div class="fp-presets" role="group" aria-label="风扇预设">
          ${profiles.map((mode,i) => `<button data-preset="${mode}">
            <svg viewBox="0 0 40 38" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linejoin="round" stroke-linecap="round"><path d="${wind[i]}"/></svg>
            ${mode}</button>`).join('')}
          <button class="fp-reset">
            <svg viewBox="0 0 24 24" width="17" height="17" fill="none" stroke="currentColor" stroke-width="1.7">
              <path d="M3 4v6h6M3.5 10A9 9 0 1 1 6 18"/></svg>恢复默认值
          </button>
        </div>
        <div class="fp-workspace">
          <div class="fp-channel-panel">
            <h2>风扇通道</h2>
            <div class="fp-channels" role="group" aria-label="风扇通道">
              ${channels.map((_, i) => `<button data-fan="${i}">
                ${rotor}<span>风扇 ${i+1}</span><span><span class="fp-speed"></span> <small>RPM</small></span>
              </button>`).join('')}
            </div>
            <p class="fp-chip"></p>
          </div>
          <div class="fp-center">
            <div class="fp-modes">
              <button data-fan-mode="smart">智能模式</button>
              <button data-fan-mode="fixed">固定转速</button>
            </div>
            <div class="fp-graph-label">
              <span>PWM (%)</span>
              <span class="fp-node-info"></span>
            </div>
            <div class="fp-plot">
              ${ticks.map(n => `<span class="fp-x" style="left:${n}%">${n}</span><span class="fp-y" style="bottom:${n}%">${n}</span>`).join('')}
              <span class="fp-x-unit">°C</span>
              <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
                <defs>
                  <linearGradient id="fp-fade" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0" stop-color="#ff263d" stop-opacity=".23"/>
                    <stop offset="1" stop-color="#ff263d" stop-opacity=".01"/>
                  </linearGradient>
                </defs>
                <path class="fp-fill" fill="url(#fp-fade)"/>
                <path class="fp-stroke" stroke="#f1f1f1" fill="none" stroke-width="1.6" vector-effect="non-scaling-stroke"/>
              </svg>
              <div class="fp-guide" hidden></div>
              ${temperatures.map((_, i) => `<button class="fp-node" data-point="${i}"></button>`).join('')}
            </div>
            <div class="fp-legend"><span>CPU Package <b></b></span><span class="fp-tip"></span></div>
          </div>
          <div class="fp-controls">
            <h2>转速反馈</h2>
            <div class="fp-telemetry">
              <div class="fp-rotor-box">${rotor}</div>
              <div><p class="fp-name"></p><div class="fp-rpm"><strong></strong> RPM</div></div>
            </div>
            <p class="fp-target">预览 PWM <b></b></p>
            <div class="fp-adjust">
              ${slider('duty','固定占空比', 1, 100, 1)}
              ${slider('rise','加速时间', 0, 10, .5)}
              ${slider('fall','减速时间', 0, 10, .5)}
            </div>
          </div>
        </div>
      </div>`;

    function updateReadings() {
      const {speeds, temp, chip} = readings(state);
      $('.fp-chip').textContent = chip;
      if (state.live) {
        const profile = state.board?.fan_policy?.Ok?.profile || '—';
        const type = state.board?.fan_type;
        $('.fp-policy').textContent = `固件策略${type == null ? '' : ' (FanType ' + type + ')'} · ${profile}　`;
      }
      $$('[data-fan]').forEach((el, i) => {
        el.querySelector('.fp-speed').textContent = speeds[i] ?? '—';
        el.classList.toggle('fp-quiet', !speeds[i]);
      });
      $('.fp-rpm strong').textContent = speeds[selected] ?? '—';
      $('.fp-rotor-box').classList.toggle('fp-on', speeds[selected] > 0);
      $('.fp-legend b').textContent = temp === null ? '—' : `${Math.round(temp*10)/10} °C`;
      const pwm = fixed() ? fan().duty : interpolate(curve(), temp);
      $('.fp-target b').textContent = pwm === null ? '—' : Math.round(pwm) + '%';
      const guide = $('.fp-guide');
      guide.hidden = temp === null;
      if (temp !== null) {
        guide.style.left = clamp(temp, 0, 100) + '%';
        guide.style.height = pwm + '%';
      }
    }
    // Polling must never replace DOM nodes or change the preview controls.
    window.refreshFanReadings = () => {
      if ($('.fan-page')) updateReadings();
    };

    function draw() {
      const points = curve();
      const lock = fixed();
      const path = lock ? `M0 ${100-fan().duty}H100` :
        `M0 ${100-points[0][1]}` + points.map(([t,y]) => `L${t} ${100-y}`).join('') + 'H100';
      $('.fp-stroke').setAttribute('d', path);
      $('.fp-fill').setAttribute('d', path + 'V100H0Z');
      const [t, y] = points[point];
      $('.fp-node-info').textContent = lock ? '固定 PWM' : `节点 ${point+1}　${t} °C  /  ${y}%`;
      $('.fp-tip').textContent = lock ? '拖动滑块调整占空比' : '拖动节点调整曲线';
      $$('.fp-node').forEach((el, i) => {
        el.hidden = lock;
        el.style.left = points[i][0] + '%';
        el.style.bottom = points[i][1] + '%';
        el.setAttribute('aria-pressed', i === point);
        el.title = `节点 ${i+1} · ${points[i][0]} °C · ${points[i][1]}%（方向键微调）`;
        el.setAttribute('aria-label', el.title);
      });
      updateReadings();
      $$('[data-preset]').forEach(el => el.setAttribute('aria-pressed', el.dataset.preset === state.fanMode));
      $$('[data-fan-mode]').forEach(el => el.setAttribute('aria-pressed', (el.dataset.fanMode === 'fixed') === lock));
      $$('[data-fan]').forEach(el => el.setAttribute('aria-pressed', +el.dataset.fan === selected));
      $('.fp-name').textContent = '风扇 ' + (selected+1);
      $$('[data-slider]').forEach(el => {
        const key = el.dataset.slider;
        const val = fan()[key];
        el.value = val;
        el.style.setProperty('--pct', (val - el.min)/(el.max - el.min)*100 + '%');
        el.parentNode.hidden = key === 'duty' && !lock;
        el.parentNode.querySelector('output').textContent = key === 'duty' ? val + '%' : val.toFixed(1) + ' s';
      });
    }

    function customize() {
      if (state.fanMode === '自定义') return;
      channels.forEach(c => { c.curve = clonePreset(state.fanMode); c.fixed = false; });
      state.fanMode = '自定义';
    }
    function move(t,y) {
      customize();
      const pts = fan().curve;
      const [pt,py] = pts[point-1] || [-1,0];
      const [nt,ny] = pts[point+1] || [101,100];
      pts[point] = [clamp(Math.round(t), pt+1, nt-1), clamp(Math.round(y), py, ny)];
      draw();
    }
    $$('.fp-node').forEach(el => {
      el.onpointerdown = e => {
        point = +el.dataset.point;
        el.setPointerCapture(e.pointerId);
        draw();
      };
      el.onpointermove = e => {
        if (!el.hasPointerCapture(e.pointerId)) return;
        const rect = $('.fp-plot').getBoundingClientRect();
        move(100*(e.clientX-rect.left)/rect.width,100*(rect.bottom-e.clientY)/rect.height);
      };
      el.onkeydown = e => {
        const delta = {ArrowLeft:[-1,0],ArrowRight:[1,0],ArrowUp:[0,1],ArrowDown:[0,-1]}[e.key];
        if (!delta) return;
        e.preventDefault();
        point = +el.dataset.point;
        const [t,y] = curve()[point];
        move(t+delta[0], y+delta[1]);
      };
      el.onclick = () => { point = +el.dataset.point; draw(); };
    });
    $$('[data-preset]').forEach(el => el.onclick = () => { state.fanMode = el.dataset.preset; draw(); });
    $$('[data-fan]').forEach(el => el.onclick = () => { selected = +el.dataset.fan; draw(); });
    $$('[data-fan-mode]').forEach(el => el.onclick = () => {
      const useFixed = el.dataset.fanMode === 'fixed';
      if (fixed() === useFixed) return;
      customize();
      fan().fixed = useFixed;
      draw();
    });
    $$('[data-slider]').forEach(el => el.oninput = () => {
      customize();
      fan()[el.dataset.slider] = Number(el.value);
      draw();
    });
    $('.fp-reset').onclick = () => {
      channels = sampleSpeeds.map(fresh);
      point = 3;
      state.fanMode = '标准';
      draw();
    };
    draw();
  };
})();
