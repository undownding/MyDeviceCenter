(() => {
  const colors = ['#ff2439', '#ff8619', '#ffd400', '#3ff5ae', '#12e1ed', '#4966ff', '#bc43fe', '#ffffff'];
  const effects = {
    solid: ['恒亮', '<circle cx="24" cy="24" r="18"/><circle cx="24" cy="24" r="5" fill="currentColor"/>'],
    breathe: ['呼吸', '<path d="M3 25h9l7-15 10 28 7-13h9"/>'],
    flash: ['闪烁', '<path d="M27 4 9 27h13l-2 17 19-25H26z"/>'],
    cycle: ['彩色循环', '<path d="M8 28A17 17 0 0 1 29 8l5 3M40 20A17 17 0 0 1 19 40l-5-3M35 3v9H25M13 45v-9h10"/><circle cx="24" cy="24" r="4" fill="currentColor"/>'],
    rainbow: ['彩虹', '<path d="M3 36a21 21 0 0 1 42 0M10 36a14 14 0 0 1 28 0M17 36a7 7 0 0 1 14 0"/>'],
    off: ['关闭', '<path d="M24 4v19M13 10a18 18 0 1 0 22 0"/>']
  };
  const svg = (shape, size = 44) =>
    `<svg width="${size}" height="${size}" viewBox="0 0 48 48" fill="none" stroke="currentColor" stroke-width="3.5" stroke-linejoin="round" aria-hidden="true">${shape}</svg>`;
  const defaults = () => ({ mode: 'whole', effect: 'rainbow', color: colors[0],
    brightness: 85, speed: 50, paint: new Map(), undo: [] });
  let state = defaults();

  // ANSI key dimensions, in units of the pitch of a single key.
  const layout = [];
  function row(y, x, keys) {
    for (const key of keys) {
      const [id, width = 1, label = id] = Array.isArray(key) ? key : [key];
      layout.push({ id, label, width, x, y });
      x += width;
    }
  }
  row(0, 0, ['Esc']);
  for (let group = 0; group < 3; group++) {
    row(0, 2 + group * 4.5, Array.from({ length: 4 }, (_, i) => 'F' + (4 * group + i + 1)));
  }
  row(0, 15.5, ['PrtSc', 'ScrLk', 'Pause']);
  row(1.45, 0, ['~', ...'1234567890-=', ['Backspace', 2]]);
  row(1.45, 15.5, ['Ins', 'Home', 'PgUp']);
  row(2.45, 0, [['Tab', 1.5], ...'QWERTYUIOP[]', ['\\', 1.5]]);
  row(2.45, 15.5, ['Del', 'End', 'PgDn']);
  row(3.45, 0, [['Caps Lock', 1.75], ..."ASDFGHJKL;'", ['Enter', 2.25]]);
  row(4.45, 0, [['ShiftLeft', 2.25, 'Shift'], ...'ZXCVBNM,./', ['ShiftRight', 2.75, 'Shift']]);
  row(4.45, 16.5, ['↑']);
  row(5.45, 0, [['CtrlLeft', 1.25, 'Ctrl'], ['Win', 1.25], ['AltLeft', 1.25, 'Alt'],
    ['Space', 6.25, ''], ['AltRight', 1.25, 'Alt'], ['Fn', 1.25], ['Menu', 1.25], ['CtrlRight', 1.25, 'Ctrl']]);
  row(5.45, 15.5, ['←', '↓', '→']);

  function keycap({ id, label, width, x, y }) {
    if (id === 'Win') label = svg('<path fill="currentColor" stroke="none" d="M3 7L22 4v18H3zm22-3L45 1v21H25zM3 25h19v18L3 40zm22 0h20v21l-20-3z"/>', 12);
    if (id === 'Menu') label = svg('<path d="M8 5h32v38H8zM14 15h20M14 24h20M14 33h20"/>', 12);
    const angle = Math.round(340 - 15 * (x + width / 2) - y * 9);
    return `<button type="button" data-key="${id}" aria-label="${id}" class="ck-key"
      style="left:${x / 18.5 * 100}%;top:${y / 6.45 * 100}%;width:${width / 18.5 * 100}%;height:${100 / 6.45}%;--hue:${angle}">
      <span class="${label.length > 1 ? 'ck-small' : ''}">${label}</span></button>`;
  }

  window.renderCherry = function(root) {
    root.innerHTML = `<div class="cherry">
      <div class="ck-heading">
        <h1>CHERRY MX 1.1 TKL</h1>
        <div class="ck-sync">
          <button data-action="lighting">同步设备 <span aria-hidden="true">›</span></button>
          <span>参与灯效同步</span><button role="switch" aria-label="参与灯效同步" class="ck-switch" data-action="sync"></button>
        </div>
      </div>
      <div class="ck-tabs">
        <button data-mode="whole">整盘灯效</button><button data-mode="keys">逐键配色</button>
        <span class="ck-note">${svg('<path d="M3 24Q24-7 45 24Q24 55 3 24Z"/><circle cx="24" cy="24" r="7"/>', 18)} 本地预览，不写入键盘</span>
      </div>
      <div class="ck-stage">
        <div class="ck-case">
          <div class="ck-bed" aria-label="87 键 ANSI 键盘">${layout.map(keycap).join('')}</div>
          <div class="ck-wordmark" aria-hidden="true"><i></i>CHERRY</div>
        </div>
      </div>
      <div class="ck-settings">
        <div class="ck-options">
          <section data-panel="whole">
            <h2>基本灯效</h2>
            <div class="ck-effects">${Object.entries(effects).map(([id, [name, icon]]) =>
              `<button data-effect="${id}">${svg(icon)}<span>${name}</span></button>`).join('')}</div>
            <p class="ck-sync-hint" aria-live="polite"></p>
          </section>
          <section data-panel="keys">
            <h2>逐键配色 <small class="ck-count"></small></h2>
            <p>选好颜色后点击键帽上色，或选择一组按键。</p>
            <div class="ck-tools">
              <button data-action="wasd">W A S D</button><button data-action="arrows">方向键</button>
              <button data-action="all">全部上色</button><button data-action="undo">撤销</button>
              <button data-action="clear">清空</button>
            </div>
          </section>
        </div>
        <section class="ck-params">
          <div class="ck-param-title"><h2>灯效设置</h2><button data-action="reset">恢复默认值</button></div>
          <div class="ck-param ck-color"><span>颜色</span><div>
            ${colors.map(c => `<button data-color="${c}" style="background:${c}" aria-label="${c}"></button>`).join('')}
            <button data-action="picker" aria-label="自定义颜色" title="自定义颜色" aria-haspopup="dialog"></button>
          </div></div>
          <label class="ck-param">亮度<input type="range" min="0" max="100" step="1" data-setting="brightness"><output></output></label>
          <label class="ck-param">速度<input type="range" min="0" max="100" step="1" data-setting="speed"><output></output></label>
        </section>
      </div>
    </div>`;

    const page = root.querySelector('.cherry');
    const get = selector => page.querySelector(selector);
    const each = (selector, update) => page.querySelectorAll(selector).forEach(update);
    function syncPreview() {
      const { effect, color, brightness, speed } = window.guiState;
      state.mode = 'whole';
      state.effect = Object.keys(effects).find(id => effects[id][0] === effect) || 'rainbow';
      state.color = color || colors[0];
      state.brightness = brightness ?? 85;
      state.speed = speed ?? 50;
    }
    function refresh() {
      const painting = state.mode === 'keys';
      const effect = painting ? 'custom' : state.effect;
      page.dataset.effect = effect;
      get('[data-action="sync"]').setAttribute('aria-checked', window.guiState.cherrySynced ? 'true' : 'false');
      get('.ck-sync-hint').textContent = window.guiState.cherrySynced
        ? '正在同步。调整本页灯效或切换到逐键配色将退出同步。'
        : '键盘独立配色，其他设备的灯效保持不变。';
      each('[data-mode]', b => b.setAttribute('aria-pressed', b.dataset.mode === state.mode));
      each('[data-panel]', panel => panel.hidden = panel.dataset.panel !== state.mode);
      each('button[data-effect]', b => b.setAttribute('aria-pressed', b.dataset.effect === effect));
      each('[data-color]', b => b.setAttribute('aria-pressed', b.dataset.color === state.color));
      const picker = get('[data-action="picker"]');
      picker.classList.toggle('chosen', !colors.includes(state.color));
      picker.style.setProperty('--custom', state.color);
      picker.title = '自定义颜色 ' + state.color.toUpperCase();
      get('.ck-count').textContent = `已上色 ${state.paint.size} / 87 键`;
      get('[data-action="undo"]').disabled = !state.undo.length;
      get('[data-action="clear"]').disabled = !state.paint.size;
      each('[data-setting]', input => {
        const setting = input.dataset.setting;
        input.disabled = effect === 'off' || (setting === 'speed' && (painting || effect === 'solid'));
        input.value = state[setting];
        input.style.setProperty('--fill', ((input.value - input.min) / (input.max - input.min) * 100) + '%');
        input.nextElementSibling.textContent = input.value + '%';
      });
      page.style.setProperty('--level', state.brightness / 100);
      page.style.setProperty('--duration', (5 - state.speed * .046) + 's');
      each('.ck-key', key => {
        const color = painting ? state.paint.get(key.dataset.key) : effect === 'off' ? null : state.color;
        key.style.setProperty('--light', effect === 'rainbow' ? 'hsl(var(--hue) 100% 59%)' : color || '#77808a');
        key.classList.toggle('ck-unlit', !color || !state.brightness);
        key.tabIndex = painting ? 0 : -1;
        key.disabled = !painting;
      });
    }
    function paint(ids) {
      state.undo.push(new Map(state.paint));
      if (state.undo.length > 100) state.undo.shift();
      if (ids.length === 0) state.paint.clear();
      for (const id of ids) state.paint.set(id, state.color);
    }
    function setColor(color) {
      state.color = color;
      if (state.mode === 'whole' && ['off', 'rainbow', 'cycle'].includes(state.effect)) state.effect = 'solid';
    }
    page.addEventListener('click', event => {
      const button = event.target.closest('button');
      if (!button) return;
      const { action, key, color, mode, effect } = button.dataset;
      if (mode === 'keys' || effect || color || action === 'reset') window.guiState.cherrySynced = false;
      if (mode) state.mode = mode;
      if (effect) state.effect = effect;
      if (color) setColor(color);
      if (key && state.mode === 'keys') paint([key]);
      switch (action) {
        case 'lighting': return window.navigate('lighting');
        case 'picker':
          return window.openColorPicker(state.color, value => {
            window.guiState.cherrySynced = false;
            setColor(value);
            refresh();
          });
        case 'sync':
          window.guiState.cherrySynced = !window.guiState.cherrySynced;
          if (window.guiState.cherrySynced) syncPreview();
          break;
        case 'reset': state = defaults(); break;
        case 'wasd': paint([...'WASD']); break;
        case 'arrows': paint([...'←↑↓→']); break;
        case 'all': paint(layout.map(k => k.id)); break;
        case 'clear': paint([]); break;
        case 'undo': if (state.undo.length) state.paint = state.undo.pop(); break;
      }
      refresh();
    });
    page.addEventListener('input', ({ target }) => {
      window.guiState.cherrySynced = false;
      if (target.dataset.setting) state[target.dataset.setting] = Number(target.value);
      refresh();
    });
    if (window.guiState.cherrySynced) syncPreview();
    refresh();
  };
})();
