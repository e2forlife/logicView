const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const src = fs.readFileSync(path.join(__dirname, '../assets/app.js'), 'utf8');

test('device menu lists serial sniffers as selectable devices', () => {
  const start = src.indexOf('function renderDeviceMenu()');
  const end = src.indexOf('async function toggleDeviceSelection(');
  assert.ok(start >= 0 && end > start);
  const code = src.slice(start, end);
  const created = [];
  const menu = {
    replaceChildren() { created.length = 0; },
    append(...nodes) { created.push(...nodes); },
  };
  const c = {
    document: {
      getElementById(id) { return id === 'device-menu' ? menu : null; },
      createElement(tag) {
        return {
          tagName: tag,
          className: '',
          textContent: '',
          dataset: {},
          children: [],
          style: {},
          setAttribute(name, value) { this[name] = value; },
          append(...nodes) { this.children.push(...nodes); },
          addEventListener() {},
        };
      },
    },
    state: {
      deviceList: [
        { id: 'demo', name: 'Demo', kind: 'demo' },
        { id: 'usb:2a0e:0020', name: 'DSLogic Plus', kind: 'usb' },
        { id: 'serial:demo-serial', name: 'Sniff Demo serial (injector)', kind: 'serial' },
      ],
      devices: [{ id: 'demo', name: 'Demo', kind: 'demo' }],
      serialPorts: [{ id: 'demo-serial', name: 'Demo serial (injector)' }],
      serialSelected: new Set(),
    },
    deviceMenuButton(id, label, options = {}) {
      return { id, label, options };
    },
  };
  vm.createContext(c);
  vm.runInContext(code, c);
  c.renderDeviceMenu();
  const sniff = created.filter((item) => item && item.id === 'serial:demo-serial');
  assert.equal(sniff.length, 1);
  assert.ok(created.some((item) => item && item.className === 'device-menu-heading' && /Sniff serial port/i.test(item.textContent)));
  assert.ok(created.some((item) => item && item.id === 'usb:2a0e:0020'));
});

test('selected serial devices create TX/RX waveform rows', () => {
  const start = src.indexOf('function selectedSerialPorts()');
  const end = src.indexOf('function serialLaneRow(');
  assert.ok(start >= 0 && end > start);
  const code = src.slice(start, end) + src.slice(
    src.indexOf('function serialLaneRow('),
    src.indexOf('function probeForRow('),
  );
  const c = {
    state: {
      devices: [
        { id: 'demo', name: 'Demo', kind: 'demo' },
        { id: 'serial:demo-serial', name: 'Sniff Demo serial (injector)', kind: 'serial' },
      ],
      serialSelected: new Set(),
      serialLanes: [],
    },
    storedColor(_key, fallback) { return fallback; },
  };
  vm.createContext(c);
  vm.runInContext(code + '\nthis.rows = serialDisplayRows();', c);
  assert.equal(c.rows.length, 2);
  assert.equal(c.rows[0].kind, 'serial');
  assert.equal(c.rows[0].port, 'demo-serial');
  assert.equal(c.rows[0].direction, 'sent');
  assert.equal(c.rows[1].direction, 'received');
});
