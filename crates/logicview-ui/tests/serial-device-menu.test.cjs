const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const src = fs.readFileSync(path.join(__dirname, '../assets/app.js'), 'utf8');

test('device menu lists sniff serial ports as selectable items', () => {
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
        const el = {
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
        return el;
      },
    },
    state: {
      deviceList: [
        { id: 'demo', name: 'Demo', kind: 'demo' },
        { id: 'usb:2a0e:0020', name: 'DSLogic Plus', kind: 'usb' },
      ],
      devices: [{ id: 'demo', name: 'Demo', kind: 'demo' }],
      serialPorts: [{ id: 'demo-serial', name: 'Demo serial (injector)' }],
      serialSelected: new Set(['demo-serial']),
    },
    deviceMenuButton(id, label, options = {}) {
      return { id, label, options };
    },
  };
  vm.createContext(c);
  vm.runInContext(code, c);
  c.renderDeviceMenu();
  const sniff = created.filter((item) => item && item.options && item.options.sniff);
  assert.equal(sniff.length, 1);
  assert.equal(sniff[0].id, 'demo-serial');
  assert.ok(created.some((item) => item && item.className === 'device-menu-heading' && /Sniff serial port/i.test(item.textContent)));
  assert.ok(created.some((item) => item && item.id === 'usb:2a0e:0020'));
});
