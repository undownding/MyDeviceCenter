(() => {
  const standard = ['#ff0000', '#ff6600', '#ffff00', '#00ff00', '#00ffff', '#0000ff', '#ff00ff', '#000000'];
  const hexPattern = /^#?[0-9a-f]{6}$/i;
  const storageKey = 'mdc.custom-colors';
  let saved = Array(8).fill(null);
  try {
    const stored = JSON.parse(localStorage.getItem(storageKey));
    if (Array.isArray(stored) && stored.length === 8 && stored.every(c =>
      c === null || (typeof c === 'string' && c.startsWith('#') && hexPattern.test(c)))) saved = stored;
  } catch { /* Local files may not have access to storage. */ }

  const clamp = (n, max = 1) => Math.max(0, Math.min(max, n));
  const toHex = rgb => '#' + rgb.map(n => n.toString(16).padStart(2, '0')).join('');
  const fromHex = hex => hex.match(/[0-9a-f]{2}/ig).map(n => parseInt(n, 16));
  function toHSV(rgb, hue) {
    const [r, g, b] = rgb;
    const max = Math.max(...rgb), diff = max - Math.min(...rgb);
    if (diff) {
      const sector = max === r ? (g - b) / diff : max === g ? 2 + (b - r) / diff : 4 + (r - g) / diff;
      hue = (sector * 60 + 360) % 360;
    }
    return {h: hue, s: max ? diff / max : 0, v: max / 255};
  }
  function toRGB({h, s, v}) {
    return [5, 3, 1].map(offset => {
      const k = (offset + h / 60) % 6;
      return Math.round(255 * v * (1 - s * clamp(Math.min(k, 4 - k))));
    });
  }

  function drag(element, start) {
    element.onpointerdown = event => {
      if (event.button !== 0 || !event.isPrimary) return;
      const move = start(event);
      if (!move) return;
      element.setPointerCapture(event.pointerId);
      element.onpointermove = e => { if (event.pointerId === e.pointerId) move(e); };
      element.onlostpointercapture = () => { element.onpointermove = null; };
      move(event);
    };
  }

  window.openColorPicker = (initial, onConfirm) => {
    if (document.getElementById('color-picker')) return;
    const dialog = document.createElement('dialog');
    dialog.id = 'color-picker';
    dialog.setAttribute('aria-labelledby', 'cp-title');
    dialog.innerHTML = `
      <h2 id="cp-title" tabindex="-1" autofocus>色彩</h2>
      <div class="cp-editor">
        <div class="cp-wheel">
          <div class="cp-ring" tabindex="0" role="slider" aria-label="色相" aria-valuemin="0" aria-valuemax="359">
            <div class="cp-arm"><svg viewBox="0 0 24 34" aria-hidden="true">
              <path d="M2 2h20v20L12 32 2 22Z" fill="#141414" stroke="#fff" stroke-width="1.4"/>
              <path d="M5 5h14v16l-7 7-7-7Z" fill="#f5f5f5"/>
            </svg></div>
          </div>
          <div class="cp-sv" tabindex="0" aria-label="饱和度和明度，可用方向键调整" role="group"><i></i></div>
        </div>
        <div class="cp-fields">
          <div class="cp-preview"><span></span><button class="cp-add" title="加入自定义颜色" aria-label="加入自定义颜色">+</button></div>
          ${['红','绿','蓝'].map((name, i) => `<label>${name}<input type="number" inputmode="numeric" min="0" max="255" step="1" data-rgb="${i}"></label>`).join('')}
          <label>HEX<input id="cp-hex" aria-label="HEX" maxlength="7" spellcheck="false" autocomplete="off"></label>
        </div>
      </div>
      <div class="cp-bottom">
        <h3>标准颜色</h3>
        <div class="cp-standard">${standard.map(c => `<button title="${c.toUpperCase()}" aria-label="${c}"><i style="background:${c}"></i></button>`).join('')}</div>
        <div class="cp-custom-heading">
          <h3>自定义颜色</h3>
          <button class="cp-undo" title="撤销色板操作" aria-label="撤销色板操作"><svg viewBox="0 0 24 24"><path d="m1 9 3 4 4-3M4 13a9 9 0 1 1 8 8"/><circle cx="13" cy="12" r="1.5" fill="currentColor"/></svg></button>
          <button class="cp-delete" title="删除选中的颜色" aria-label="删除选中的颜色"><svg viewBox="0 0 24 24"><path d="M2 5h20M9 2h6M5 7l1 15h12l1-15M10 10v8m4-8v8"/></svg></button>
        </div>
        <div class="cp-custom">${'<button><i></i></button>'.repeat(8)}</div>
        <div class="cp-actions"><button class="cp-confirm">确定</button><button class="cp-cancel">取消</button></div>
      </div>`;
    document.body.append(dialog);
    const find = selector => dialog.querySelector(selector);
    const ring = find('.cp-ring'), sv = find('.cp-sv'), hex = find('#cp-hex');
    const rgb = [...dialog.querySelectorAll('[data-rgb]')];
    const slots = [...dialog.querySelectorAll('.cp-custom button')];
    const undo = [];
    let palette = [...saved], selected = -1, hsv = toHSV(fromHex(initial), 0);

    function paintPalette() {
      slots.forEach((button, i) => {
        const color = palette[i];
        button.firstElementChild.style.background = color || 'transparent';
        button.title = color ? color.toUpperCase() : '保存当前颜色到此位置';
        button.setAttribute('aria-label', `自定义颜色 ${i + 1}，${button.title}`);
        button.setAttribute('aria-pressed', selected === i);
      });
      find('.cp-delete').disabled = selected === -1;
      find('.cp-undo').disabled = !undo.length;
      find('.cp-add').disabled = !palette.includes(null) && selected === -1;
      find('.cp-add').title = !palette.includes(null) ? '选择色块后可覆盖保存' : '加入自定义颜色';
    }
    function render(editing) {
      const values = toRGB(hsv), color = toHex(values);
      dialog.style.setProperty('--cp-color', color);
      dialog.style.setProperty('--cp-hue', hsv.h);
      ring.setAttribute('aria-valuenow', Math.round(hsv.h) % 360);
      sv.firstElementChild.style.left = hsv.s * 100 + '%';
      sv.firstElementChild.style.top = (1 - hsv.v) * 100 + '%';
      rgb.forEach((input, i) => { if (input !== editing) input.value = values[i]; });
      if (editing !== hex) hex.value = color.toUpperCase();
      for (const input of [...rgb, hex]) input.removeAttribute('aria-invalid');
      find('.cp-confirm').disabled = false;
      paintPalette();
    }
    function selectColor(color, index = -1) {
      selected = index;
      hsv = toHSV(fromHex(color), hsv.h);
      render();
    }
    function changeSlot(index, color) {
      if (index < 0) return;
      undo.push({ palette: [...palette], selected });
      palette[index] = color;
      selected = color ? index : -1;
      paintPalette();
    }
    find('.cp-add').onclick = () => {
      const empty = palette.indexOf(null);
      changeSlot(empty < 0 ? selected : empty, toHex(toRGB(hsv)));
    };
    find('.cp-delete').onclick = () => changeSlot(selected, null);
    find('.cp-undo').onclick = () => {
      if (undo.length) ({ palette, selected } = undo.pop());
      paintPalette();
    };
    dialog.querySelectorAll('.cp-standard button').forEach((button, i) => {
      button.onclick = () => selectColor(standard[i]);
    });
    slots.forEach((button, i) => {
      button.onclick = () => palette[i] ? selectColor(palette[i], i) : changeSlot(i, toHex(toRGB(hsv)));
    });

    for (const field of [...rgb, hex]) {
      field.oninput = () => {
        const valid = field === hex ? hexPattern.test(hex.value) : field.value !== '' && field.validity.valid;
        if (!valid) {
          field.setAttribute('aria-invalid', 'true');
          find('.cp-confirm').disabled = true;
          return;
        }
        const values = field === hex ? fromHex(hex.value) : toRGB(hsv);
        if (field !== hex) values[field.dataset.rgb] = field.valueAsNumber;
        hsv = toHSV(values, hsv.h);
        render(field);
      };
      field.onchange = () => { if (!field.hasAttribute('aria-invalid')) render(); };
    }

    drag(ring, event => {
      const box = ring.getBoundingClientRect();
      const cx = box.left + box.width / 2, cy = box.top + box.height / 2;
      const distance = Math.hypot(event.clientX - cx, event.clientY - cy) / box.width;
      if (distance < .39 || distance > .54) return;
      return e => {
        hsv.h = (Math.atan2(e.clientX - cx, cy - e.clientY) * 180 / Math.PI + 360) % 360;
        render();
      };
    });
    drag(sv, () => {
      const box = sv.getBoundingClientRect();
      return e => {
        hsv.s = clamp((e.clientX - box.left) / box.width);
        hsv.v = 1 - clamp((e.clientY - box.top) / box.height);
        render();
      };
    });
    for (const control of [ring, sv]) {
      control.onkeydown = event => {
        if (!event.key.startsWith('Arrow')) return;
        event.preventDefault();
        const step = (event.shiftKey ? 10 : 1) * (['ArrowUp', 'ArrowRight'].includes(event.key) ? 1 : -1);
        if (control === ring) hsv.h = (hsv.h + step + 360) % 360;
        else if (['ArrowLeft','ArrowRight'].includes(event.key)) hsv.s = clamp(hsv.s + step / 100);
        else hsv.v = clamp(hsv.v + step / 100);
        render();
      };
    }
    drag(find('#cp-title'), event => {
      const box = dialog.getBoundingClientRect();
      const dx = event.clientX - box.left, dy = event.clientY - box.top;
      return e => {
        dialog.style.margin = '0';
        dialog.style.inset = 'auto';
        dialog.style.left = clamp(e.clientX - dx, innerWidth - box.width) + 'px';
        dialog.style.top = clamp(e.clientY - dy, innerHeight - box.height) + 'px';
      };
    });
    const center = () => {
      dialog.style.removeProperty('margin');
      dialog.style.removeProperty('inset');
    };
    const close = () => {
      window.removeEventListener('hashchange', close);
      window.removeEventListener('resize', center);
      dialog.close();
      dialog.remove();
    };
    find('.cp-cancel').onclick = close;
    dialog.oncancel = event => { event.preventDefault(); close(); };
    window.addEventListener('hashchange', close);
    window.addEventListener('resize', center);
    find('.cp-confirm').onclick = () => {
      saved = palette;
      try { localStorage.setItem(storageKey, JSON.stringify(saved)); } catch { /* Keep the session palette. */ }
      close();
      onConfirm(toHex(toRGB(hsv)));
    };
    dialog.onkeydown = e => {
      if (e.key === 'Enter' && e.target.tagName === 'INPUT') find('.cp-confirm').click();
    };
    render();
    dialog.showModal();
  };
})();
