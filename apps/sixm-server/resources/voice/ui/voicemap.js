'use strict';
// Draws what client.luau sends; it never asks for focus or sends anything back.
const $=id=>document.getElementById(id);
function renderVoice(d) {
  const hud = $('voiceHud'), names = $('listeners');
  const channel = d.team || !d.distance;
  const showRange = !channel || (d.preset && !d.live);
  hud.classList.toggle('live', d.live);
  hud.classList.toggle('preview', d.preset);
  $('rangeKey').textContent = d.key;
  $('rangeKey').hidden = !d.key || d.live;
  $('meter').hidden = !!d.deadChat;
  $('channel').textContent = d.deadChat ? 'Dead chat' : channel && !showRange ? (d.team ? 'Team' : 'Channel')
    : (channel ? 'Preset / ' : '') + d.mode;
  $('metres').textContent = showRange ? d.metres + ' m' : '';
  $('metres').hidden = !showRange;
  $('meter').className = showRange ? d.mode : 'all';
  names.hidden = !d.live;
  if (d.live) {
    const rows = Array.isArray(d.names) ? d.names : [];
    const caption = !d.names ? 'Transmitting' : rows.length ? 'Sent to' : 'No listeners';
    names.replaceChildren(document.createTextNode(caption));
    for (const name of rows.slice(0, 5)) {
      const row = document.createElement('bdi');
      row.textContent = name;
      names.append(row);
    }
    if (rows.length > 5) names.append('+' + (rows.length - 5) + ' more');
  }
  hud.hidden = false;
}
window.addEventListener('message',({data})=>{
  if(data?.type==='voice-hud') renderVoice(data);
  else if(data?.type==='voice-hud-hide') $('voiceHud').hidden=true;
});
