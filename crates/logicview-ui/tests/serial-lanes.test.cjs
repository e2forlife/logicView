const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const src = fs.readFileSync(path.join(__dirname, '../assets/app.js'), 'utf8');

function sliceBetween(startName, endName) {
  const start = src.indexOf(startName);
  const end = src.indexOf(endName, start + 1);
  assert.ok(start >= 0, startName);
  assert.ok(end > start, endName);
  return src.slice(start, end);
}

test('injected sent/received rows become serial waveform lanes', () => {
  const code = [
    sliceBetween('function serialDisplayRows()', 'function serialLaneRow('),
    sliceBetween('function serialLaneRow(', 'function probeForRow('),
    'function storedColor(key, fallback) { return fallback; }',
  ].join('\n');
  const c = {
    state: {
      serialLanes: [
        { port: 'demo-serial', direction: 'sent', text: 'CMD\\n', start_sample: 1000, end_sample: 1001 },
        { port: 'demo-serial', direction: 'received', text: 'ACK\\n', start_sample: 1500, end_sample: 1501 },
      ],
      serialSelected: new Set(['demo-serial']),
    },
  };
  vm.createContext(c);
  vm.runInContext(code, c);
  const rows = c.serialDisplayRows();
  assert.equal(rows.length, 2);
  assert.equal(rows[0].kind, 'serial');
  assert.equal(rows[0].direction, 'sent');
  assert.equal(rows[1].direction, 'received');
  assert.match(rows[0].key, /serial:demo-serial:sent/);
  assert.match(rows[1].name, /RX host/);
});

test('drawSerialLanes paints hexagons for injected bursts', () => {
  const helpers = [
    'function traceColor(c){return c;}',
    'function drawHexagons(ctx, rows, top, bot, color, canvasW, labelOf){ ctx._calls.push(rows.map(labelOf)); }',
    sliceBetween('function drawSerialLanes(', 'function drawCondensedRows('),
  ].join('\n');
  const c = {
    state: {
      hidden: new Set(),
      serialLanes: [
        { port: 'demo-serial', direction: 'sent', text: 'CMD', start_sample: 10, end_sample: 20 },
        { port: 'demo-serial', direction: 'received', text: 'ACK', start_sample: 30, end_sample: 40 },
      ],
    },
  };
  vm.createContext(c);
  vm.runInContext(helpers, c);
  const ctx = { save() {}, restore() {}, _calls: [] };
  const layout = [
    { row: { kind: 'serial', key: 'serial:demo-serial:sent', port: 'demo-serial', direction: 'sent', color: '#ff8a5b' }, top: 0, height: 40 },
    { row: { kind: 'serial', key: 'serial:demo-serial:received', port: 'demo-serial', direction: 'received', color: '#3dcc8e' }, top: 40, height: 40 },
  ];
  c.drawSerialLanes(ctx, 800, layout);
  assert.deepEqual(ctx._calls, [['CMD'], ['ACK']]);
});
