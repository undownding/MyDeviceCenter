/* Shared device artwork. The optional Armoury Crate PNG stays on this PC. */
window.art = (() => {
  const repeat = (n, fn) => Array.from({length:n}, (_,i) => fn(i)).join('');
  const shapes = {
    menu:'M3 5h18M3 12h18M3 19h18',
    expand:'M3 9V3h6m6 0h6v6m0 6v6h-6m-6 0H3v-6',
    home:'M2 11 12 2l10 9M5 9v12h5v-7h4v7h5V9',
    keyboard:'M2 5h20v14H2zM5 9h.4m3 0h.4m3 0h.4m3 0h.4m3 0h.4M5 12h.4m3 0h.4m3 0h.4m3 0h.4m3 0h.4M8 15h8',
    lighting:'M7 3h10l5 9-5 9H7l-5-9zM12 3l-5 9 5 9m0-18 5 9-5 9',
    fan:'M12 9C8 6 10 1 14 2c5 1 3 6 0 8m1 2c3-4 8-2 7 2-1 5-6 3-8 0m-2 1c4 3 2 8-2 7-5-1-3-6 0-8m-1-2c-3 4-8 2-7-2 1-5 6-3 8 0M15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0Z',
    settings:'M9 3V1.8h6V4l3 2 2-1 2 5-2 1v3l2 1-2 4-2-1-3 2v2H9v-2l-3-2-2 1-2-4 2-1v-3l-2-1 2-5 2 1 3-2zM16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0',
    go:'M9 5l7 7-7 7',
    check:'M4 12l5 5L20 6',
    quiet:'M3 10h12a3 3 0 1 0-3-3M3 14h8a3 3 0 1 1-3 3',
    normal:'M2 8h9a3 3 0 1 0-3-3M2 12h17a3 3 0 1 0-3-3M2 16h11a3 3 0 1 1-3 3',
    fast:'M1 7h9a2.5 2.5 0 1 0-2.5-2.5M1 11h18a3 3 0 1 0-3-3M1 15h17a3 3 0 1 1-3 3M1 19h9',
    full:'M1 3h22M3 7h18M5 11h14M8 15h8m-6 4h4m-2 3h.1',
    tune:'M5 2v4m0 4v12M3 6h4v4H3ZM12 2v12m0 4v4m-2-8h4v4h-4zM19 2v6m0 4v10m-2-14h4v4h-4Z',
    solid:'M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0M15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0',
    pulse:'M1 13h4l4-9 6 16 3-7h5',
    cycle:'M21 9A9.5 9.5 0 0 0 4 6L2 9m0-6v6h6M3 15a9.5 9.5 0 0 0 17 3l2-3m0 6v-6h-6',
    rainbow:'M2 18a10 10 0 1 1 20 0m-16 0a6 6 0 1 1 12 0m-8 0a2 2 0 1 1 4 0',
    off:'M4 4l16 16M7 3a10 10 0 0 1 14 14M3 7a10 10 0 0 0 14 14',
    flash:'M14 2 4 14h7l-1 8 10-13h-7z',
    info:'M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0M12 11v6m0-10v.5'
  };
  const icon = (id,size=20) => `<svg aria-hidden="true" width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="${size>26?1.4:1.6}" stroke-linejoin="round" stroke-linecap="round"><path d="${shapes[id]}"/></svg>`;
  let boardMissing = false;
  function board() {
    return boardMissing ? drawnBoard() :
      '<img class="pcb" src="assets/board.png" alt="" draggable="false">';
  }
  // An image error doesn't bubble. Capture it for dynamically rendered pages.
  document.addEventListener('error', event => {
    if (!event.target.matches?.('img.pcb')) return;
    boardMissing = true;
    event.target.outerHTML = drawnBoard();
  }, true);

  function drawnBoard() {
    return `<svg class="pcb" viewBox="0 0 284 310" fill="none" stroke="#979da6" stroke-width="1" aria-hidden="true">
    <path fill="#111214" d="M9 14h21l5 5h45v-6h190l5 5v276l-5 5H11z"/>
    <g stroke="#45494e" stroke-width=".8">
    ${repeat(12,i=>`<path d="M${84+i*3} 136v${12+i}l${28-i} ${28-i}h${108-i}l18 18"/>`)}
    ${repeat(14,i=>`<path d="M${119+i*4} 215v${18+i}l${-31+i} ${31-i}v28"/>`)}
    ${repeat(18,i=>`<path d="M181 ${65+i*3}h${9+i%4*2}l10 10h15"/>`)}
    </g>
    <g fill="#17191c">
      <path d="M12 8h18l43 43v88l-21 21H12z"/><path d="M34 18h49V9h90l26 26v8H66z"/>
      <path d="M13 12h14l37 37v86l-18 18H13Z" stroke="#50545b"/>
      <path d="M12 113 44 81l15 1-47 47M12 136l41-41M83 12h53l24 24H77L59 18" stroke="#565b63"/>
      <path d="M30 74 54 50l-7 18-14 14h12l-15 15H19l10-12h-9z" fill="#8b929b" stroke="none"/>
      <path d="M15 141 37 119h9l-22 22z" fill="#ff2439" stroke="none"/>
      <rect x="99" y="56" width="82" height="86" rx="7"/><rect x="104" y="60" width="72" height="77" rx="3" stroke="#5b6168"/>
      <rect x="111" y="66" width="58" height="65" rx="5" fill="#202328" stroke="#bec3ca"/><path d="M116 72h48v52h-48zM183 59v76l7 8v-13"/>
      <path d="M62 155h110l16 17v8H62zM61 212h111l14 14H61z"/>
      <path d="M205 204h53v58h-75v-36z"/><path stroke="#555b62" d="M212 210h42v42h-68z"/>
    </g>
    <g fill="#b4b7bd" stroke="none" font-family="Arial" font-weight="900" font-style="italic">
      <text x="140" y="103" text-anchor="middle" font-size="13">intel</text>
      <text x="231" y="241" text-anchor="middle" font-size="16">TX</text>
      <text x="108" y="171" font-size="7" letter-spacing="2">T X GAMING</text>
    </g>
    ${repeat(4,i=>`<g transform="translate(${205+i*13} 28)"><path fill="#1c1d20" d="M0 0h7v151H0z"/><path d="M3 8v60m0 4v71" stroke="${i%2?'#db4250':'#777f87'}" stroke-width="2"/><path d="M0 9h7M0 143h7"/></g>`)}
    ${repeat(2,i=>`<g transform="translate(51 ${188+i*76})"><path d="M0 0h144v9H0zM143 0h6v6h-6M4 3h17v3H4zM25 3h114v3H25z"/><path d="M4 12h135" stroke="#484c51"/></g>`)}
    <g stroke="#666d76">
    ${repeat(9,i=>`<rect x="${87+i*12}" y="45" width="9" height="7" rx="1"/>`)}
    ${repeat(8,i=>`<circle cx="85" cy="${58+i*11}" r="4"/><rect x="92" y="${55+i*11}" width="4" height="7"/>`)}
    ${repeat(8,i=>`<circle cx="22" cy="${172+i*14}" r="4"/><rect x="31" y="${168+i*14}" width="9" height="8"/>`)}
    ${repeat(8,i=>`<rect x="${41+i*27}" y="282" width="23" height="9"/>`)}
    ${repeat(8,i=>`<path d="M263 ${69+i*9}h7v6h-7z"/>`)}
    ${repeat(10,i=>`<rect x="${70+i*10}" y="234" width="6" height="9"/>`)}
    <path d="M52 239h11v11H52zM45 203h8v8h-8zM189 188h70v9h-70zM263 224h7v30h-7z"/>
    </g>
    ${[[20,20],[263,23],[265,184],[21,288],[264,289],[68,168],[163,288]].map(([x,y])=>`<circle cx="${x}" cy="${y}" r="3.5" fill="#101113"/>`).join('')}
    </svg>`;
  }
  function keyboard() {
    const rows = [[1,0,1,1,1,1,0,1,1,1,1,0,1,1,1,1],[...Array(13).fill(1),2],[1.5,...Array(12).fill(1),1.5],[1.75,...Array(11).fill(1),2.25],[2.25,...Array(10).fill(1),2.75],[1.25,1.25,1.25,6.25,1.25,1.25,1.25,1.25]];
    return `<svg class="mini-keyboard" aria-hidden="true" viewBox="0 0 240 93"><rect x="1" y="1" width="238" height="91" rx="4" fill="#121316" stroke="#74767f"/>
      ${rows.map((row,r)=>{
        let x=7;
        function key(w) {
          let rect = `<rect x="${x}" y="${7+r*13+(r?4:0)}" width="${w*12-2}" height="10" rx="1" style="--k:${x/240}" stroke="hsl(${Math.round(x*1.35+153)%360} 80% 63%)" fill="#202127" stroke-width="1.1"/>`;
          x+=w*12;
          return rect;
        }
        let group=row.map(w=>{ if(w)return key(w); x+=8;return ''; }).join('');
        x=197;
        if (r===4) x+=12;
        return group+repeat([3,3,3,0,1,3][r],()=>key(1));
      }).join('')}</svg>`;
  }
  const ram = () => `<svg viewBox="0 0 180 110" fill="none" stroke="#cad0d7" stroke-width="1.6" aria-hidden="true">${repeat(2,i=>`<g transform="translate(${7+i*12} ${10+i*46})"><path d="M0 31V6h10l6-6h115l6 6h13v25h-8v6H8v-6z"/><path d="M8 31h134M16 7h114M4 13l14 14h117l12-12M69 31v6" stroke="#727982"/>${repeat(11,j=>`<path d="m${32+j*8} 13 6 8"/>`)}</g>`)}</svg>`;
  const strip = () => `<svg viewBox="0 0 180 110" fill="none" stroke="#ccd1da" stroke-width="1.6" aria-hidden="true">
    <path d="M98 67V54a44 44 0 1 0-44 44h110V84H54a30 30 0 1 1 30-30v13z"/>
    ${repeat(13,i=>`<rect width="6" height="6" x="51" y="14" transform="rotate(${i*22.5+180} 54 54)"/>`)}
    ${repeat(6,i=>`<rect width="6" height="6" x="${68+i*17}" y="88"/>`)}</svg>`;
  return {icon,board,keyboard,ram,strip};
})();
