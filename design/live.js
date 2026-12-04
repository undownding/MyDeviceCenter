/* The standalone design keeps its sample data. Only the native host sets this flag. */
if (window.mdcDesktop) {
  const post = message => window.ipc.postMessage(message);
  const settings = $('#preferences');
  settings.innerHTML = `
    <form method="dialog"><button aria-label="关闭" class="close-dialog">×</button></form>
    <h2>采集设置</h2>
    <p>系统与显卡每秒刷新。开启主板监控后，Windows 会请求管理员权限，仅用于读取温度、风扇策略和转速。</p>
    <dl id="sources"></dl>
    <p id="board-error" role="status"></p>
    <button id="board-toggle" class="action"></button>`;
  settings.onchange = null;
  const toggle = $('#board-toggle');
  let monitoring = false, stopping = false, note = '';
  const fmt = (n, decimals=0) => Number.isFinite(n) ? Number(n.toFixed(decimals)) : null;
  const pct = (n, max) => max && Number.isFinite(n) ? fmt(n*100/max,1) : null;
  const bar = (n, max) => n == null ? null : Math.min(100,Math.max(0,n*100/max));
  const hidStatus = id => {
    const hid = state.probe?.hid_interfaces;
    if (!hid) return '正在检测';
    if (!hid.Ok) return '检测失败';
    return hid.Ok.some(d=>d.vid_pid===id) ? '已连接' : '未检测到';
  };

  function metrics(sample, info, sensors) {
    const gpu = sample?.nvidia_gpu_0.Ok;
    const memory = sample?.memory;
    const disk = sample?.disks.Ok?.find(d=>d.mount.toUpperCase().startsWith('C:'));
    const channels = sensors?.channels ?? [];
    const byName = (name,unit) => channels.find(c=>c.name===name && c.unit===unit)?.value;
    const fan = i => fmt(channels.find(c=>c.id.endsWith('/fan/'+i) && c.unit==='RPM')?.value);
    const row = (name,value,unit,max) => [name,fmt(value,1),unit,bar(value,max)];
    return group('频率',[
      row('CPU',sample?.cpu_max_reported_mhz,'MHz',6000),
      row('GPU',gpu?.graphics_clock_mhz,'MHz',3200),
      row('内存',info?.memory_mt_s,'MT/s',8000)
    ])+group('温度',[
      row('CPU Core',byName('CPU Core','C'),'°C',100),
      row('CPU Package',sensors?.cpu_package_c,'°C',100),
      row('GPU',gpu?.temperature_c,'°C',100)
    ])+group('使用率',[
      ['CPU',fmt(sample?.cpu_usage_percent,1),'%'],['GPU',fmt(gpu?.usage_percent),'%'],
      ['内存',pct(memory?.used_bytes,memory?.total_bytes),'%'],
      ['磁盘 (C:)',pct(disk?.total_bytes-disk?.available_bytes,disk?.total_bytes),'%']
    ])+group('风扇',[
      ['Fan #1',fan(0),'RPM'],['Fan #2',fan(1),'RPM'],['Fan #3',fan(2),'RPM'],
      ['GPU Fan',fmt(gpu?.fan_0_rpm),'RPM']
    ])+group('电压',['Vcore','AVCC','+3.3V','+3V Standby'].map(name=>[name,fmt(byName(name,'V'),3),'V']));
  }

  window.updateDesktop = () => {
    const sample = state.snapshot;
    const system = state.probe?.system?.Ok;
    const sensors = state.board?.sensors?.Ok;
    const motherboard = system?.board || sensors?.motherboard || '主板型号未知';
    const cherry = hidStatus('046A:01BC');
    const aura = hidStatus('0B05:19AF');
    $('.preview-tag').textContent = state.error || (sample ?
      `实时监控 · ${new Date(sample.timestamp_ms).toLocaleTimeString('zh-CN',{hour12:false})}　调节仅预览` : '正在读取硬件');
    const label = stopping ? '正在停止' : !monitoring ? '启用主板监控' : !sensors
      ? '正在请求主板读数' : sensors.channels.length ? '主板监控已开启' : '主板通道暂不可用';
    toggle.disabled = stopping;
    toggle.textContent = monitoring ? (stopping?'正在停止':'停止主板监控') : '启用主板监控';
    $('#board-error').textContent = note || state.board?.sensors?.Err ||
      (sensors && !sensors.channels.length ? '当前无法读取主板通道，已隐藏相关读数。' : '') ||
      (state.board?.fan_policy?.Err ? '风扇策略不可用 · '+state.board.fan_policy.Err : '');
    const sources = [
      ['NVIDIA NVML',sample?.nvidia_gpu_0?.Ok?.name || sample?.nvidia_gpu_0?.Err || '—'],
      ['GPU 功耗',sample?.nvidia_gpu_0?.Ok?.power_w != null ? fmt(sample.nvidia_gpu_0.Ok.power_w,1)+' W' : '—'],
      ['显存使用',sample?.nvidia_gpu_0?.Ok?.memory ? fmt(sample.nvidia_gpu_0.Ok.memory.used_bytes/2**30,2)+' GiB' : '—'],
      ['PawnIO',state.probe?.pawn_io_driver_state?.Ok || '不可用'],
      ['ASUS 风扇策略',state.board?.fan_policy?.Ok?.profile || '—'],
      ['Aura HID',aura],['CHERRY HID',cherry]
    ];
    $('#sources').replaceChildren(...sources.flatMap(([key,value])=>[key,value].map((text,i)=>{
      const item=document.createElement(i?'dd':'dt');item.textContent=text;return item;
    })));
    if (root.classList.contains('dashboard')) {
      $('.sample-choice').lastChild.textContent=label;
      $('.board-hero h2').textContent=motherboard;
      $('.board-hero p').textContent=sample?.cpu_model || '正在读取 CPU';
      $('.board-hero p+p').textContent=[
        sample ? `${fmt(sample.memory.total_bytes/2**30,1)} GiB 系统内存` : '',
        system?.bios ? `BIOS ${system.bios}` : ''
      ].filter(Boolean).join(' · ');
      $('.gpu-model').textContent=sample?.nvidia_gpu_0.Ok?.name || 'NVIDIA 数据不可用';
      $('.keyboard-entry span').textContent=cherry+' · '+(state.cherrySynced?'同步预览':'独立预览');
      $('.device-area h2').textContent='外设';
      $('.mode-area h2').textContent='风扇模式预览';
      $('.metrics').innerHTML=metrics(sample,system,sensors);
    }
    if ($('[data-device="0"]')) {
      $('[data-device="0"] span').textContent=motherboard;
      [aura,'预览','预览',cherry].forEach((status,i)=>{
        const check=$('[data-device="'+i+'"] .device-check');
        check.title=status;
        const kind=devices[i][0];
        check.lastChild.textContent=kind+' · '+status;
      });
      $('[data-device="1"] span').textContent='系统内存';
    }
    window.refreshFanReadings();
  };
  toggle.onclick=()=>{
    note='';
    if(monitoring) { stopping=true;post('disable-board'); }
    else { monitoring=true;state.board=null;post('enable-board'); }
    window.updateDesktop();
  };
  let samples=0;
  window.receiveHardware = message => {
    if (Object.hasOwn(message,'stopped')) {
      stopping=monitoring=false;
      note=message.stopped || state.board?.sensors?.Err || '';
      state.board=null;
    } else {
      Object.assign(state,message);
      if (message.board && !stopping) monitoring=true;
    }
    window.updateDesktop();
    if (window.mdcSmoke && message.snapshot && ++samples>=2 && state.probe) {
      if (document.querySelectorAll('.metric').length===18 &&
          $('.board-hero p').textContent===state.snapshot.cpu_model &&
          $('.metrics').innerText.includes(String(state.snapshot.cpu_max_reported_mhz))) {
        post('smoke-ok');
      }
    }
  };
  render();
  post('ready');
}
