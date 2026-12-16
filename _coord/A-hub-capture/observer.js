/* ============================================================================
 * ATK.ChromaBridge · Agent A — ATK HUB WebHID 被动观察器 (observer.js)
 * ----------------------------------------------------------------------------
 * 目的   : 记录官方 ATK HUB 网页与真实键盘之间的全部 HID output / input 报文，
 *          为验证顶层命令 0x20 全帧灯光协议（rgb_stream.rs 候选）取证。
 * 目标   : ATK VELOTA FUZZY63 V2 — VID 0x373B / PID 0x12A6, MI_01,
 *          usage page 0xFF60 / usage 0x0061, report id 0, payload 384 字节。
 * 安全   : 只观察（OBSERVE-ONLY）。本脚本自己绝不主动调用 sendReport /
 *          sendFeatureReport / receiveFeatureReport 发任何命令。
 *          下面的 wrapper 只记录、然后把【站点自己发起的调用】原样透传，
 *          不修改、不拦截、不重放、不补发任何字节。
 *          不碰固件 / Flash / EEPROM / Bootloader / 键map / 回报率。
 * 安装   : 在 https://hub.atk.pro/ 页面 DevTools Console 里整段粘贴执行，
 *          必须赶在点击站点「连接设备」按钮之前；或用 A-observer-ready.md
 *          里的 Tampermonkey 包装（@run-at document-start）。
 * 导出   : __ATK_OBS__.downloadJSONL()   → 原始报文 jsonl（首选，交给分析）
 *          __ATK_OBS__.downloadJSON()    → 带 meta 的完整 JSON
 * 打点   : __ATK_OBS__.mark('进入音乐律动')  → 把界面操作与报文时间轴对齐
 * 统计   : __ATK_OBS__.stats()
 * ==========================================================================*/
(() => {
  'use strict';
  const TAG = '[ATK-OBS]';
  if (window.__ATK_OBS__) {
    console.warn(TAG, 'already installed — refusing to double-patch');
    return;
  }
  if (!('hid' in navigator)) {
    console.error(TAG, 'navigator.hid 不可用：需要 Chrome/Edge + https 页面');
    return;
  }

  // ---- 目标设备过滤 -------------------------------------------------------
  const TARGET = {
    vendorId: 0x373B,
    productId: 0x12A6,
    usagePage: 0xFF60,
    usage: 0x0061,
    nameRe: /fuzzy|velota/i,
  };

  function isTarget(dev) {
    try {
      if (!dev) return false;
      if (dev.vendorId === TARGET.vendorId && dev.productId === TARGET.productId) return true;
      if (TARGET.nameRe.test(dev.productName || '')) return true;
      return (dev.collections || []).some(
        (c) => c.usagePage === TARGET.usagePage && c.usage === TARGET.usage
      );
    } catch (_e) {
      return false;
    }
  }

  // ---- 记录存储 -----------------------------------------------------------
  const records = [];
  let seq = 0;
  let exported = false;
  const installedWall = new Date().toISOString();
  const attached = new WeakSet();

  function push(rec) {
    rec.seq = seq++;
    rec.wallIso = new Date().toISOString();
    rec.tMs = +performance.now().toFixed(3); // 单调时钟，用于算频率/间隔
    records.push(rec);
    return rec;
  }

  function meta(event, detail) {
    return push({ dir: 'meta', event, detail: detail === undefined ? null : detail });
  }

  function bytesOf(data) {
    if (data instanceof ArrayBuffer) return Array.from(new Uint8Array(data));
    if (ArrayBuffer.isView(data)) {
      return Array.from(new Uint8Array(data.buffer, data.byteOffset, data.byteLength));
    }
    if (Array.isArray(data)) return data.slice();
    return [];
  }

  function toHex(bytes) {
    return bytes.map((b) => b.toString(16).padStart(2, '0')).join(' ');
  }

  // 注意：WebHID 的 data 不含 report id 前缀字节。对 report id 0 的设备，
  // data[0] 就是顶层命令字节（候选 0x20）。若站点实际传 385 字节且首字节为
  // 0x00，则真正命令在 data[1] —— 分析时两种都要核对，原始字节全量保留。
  function report(dir, dev, reportId, data) {
    const bytes = bytesOf(data);
    return push({
      dir, // 'out' | 'in' | 'feature-out' | 'feature-in'
      reportId,
      byteLength: bytes.length,
      cmdByte: bytes.length ? bytes[0] : null,
      data: bytes,
      hex: toHex(bytes),
      device: {
        vendorId: dev.vendorId,
        productId: dev.productId,
        productName: dev.productName || '',
      },
    });
  }

  function devMeta(dev) {
    return {
      vendorId: dev.vendorId,
      productId: dev.productId,
      productName: dev.productName || '',
      opened: !!dev.opened,
      collections: (dev.collections || []).map((c) => ({
        usagePage: c.usagePage,
        usage: c.usage,
      })),
    };
  }

  function attach(dev) {
    if (!isTarget(dev) || attached.has(dev)) return;
    attached.add(dev);
    dev.addEventListener('inputreport', (e) => {
      try {
        report('in', e.device, e.reportId, e.data);
      } catch (err) {
        console.warn(TAG, 'input log error', err);
      }
    });
    meta('attached', devMeta(dev));
    console.info(TAG, 'attached to', dev.productName, devMeta(dev));
  }

  // ---- 原型补丁：只记录 + 透传站点自己的调用 ------------------------------
  const P = HIDDevice.prototype;

  const origSendReport = P.sendReport;
  P.sendReport = function (reportId, data) {
    if (isTarget(this)) {
      try {
        report('out', this, reportId, data);
      } catch (err) {
        console.warn(TAG, 'output log error', err);
      }
    }
    return origSendReport.call(this, reportId, data); // 透传，绝不改参数
  };

  const origSendFeatureReport = P.sendFeatureReport;
  P.sendFeatureReport = function (reportId, data) {
    if (isTarget(this)) {
      try {
        report('feature-out', this, reportId, data);
      } catch (err) {
        console.warn(TAG, 'feature-out log error', err);
      }
    }
    return origSendFeatureReport.call(this, reportId, data);
  };

  const origReceiveFeatureReport = P.receiveFeatureReport;
  P.receiveFeatureReport = function (reportId) {
    const p = origReceiveFeatureReport.call(this, reportId);
    if (isTarget(this)) {
      return Promise.resolve(p).then((dv) => {
        try {
          report('feature-in', this, reportId, dv);
        } catch (err) {
          console.warn(TAG, 'feature-in log error', err);
        }
        return dv;
      });
    }
    return p;
  };

  const origOpen = P.open;
  P.open = function () {
    const p = origOpen.apply(this, arguments);
    return Promise.resolve(p).then((res) => {
      try {
        if (isTarget(this)) meta('open', { productName: this.productName });
        attach(this);
      } catch (_e) { /* 观察失败不影响站点 */ }
      return res;
    });
  };

  const origClose = P.close;
  P.close = function () {
    try {
      if (isTarget(this)) meta('close', { productName: this.productName });
    } catch (_e) { /* ignore */ }
    return origClose.apply(this, arguments);
  };

  // requestDevice 包装：同步调用原函数以保留用户手势（transient activation）
  const origRequestDevice = navigator.hid.requestDevice;
  navigator.hid.requestDevice = function (options) {
    try {
      meta('requestDevice', { options: options || null });
    } catch (_e) { /* ignore */ }
    const p = origRequestDevice.call(navigator.hid, options);
    return Promise.resolve(p).then((devs) => {
      try {
        (devs || []).forEach(attach);
      } catch (_e) { /* ignore */ }
      return devs;
    });
  };

  navigator.hid.addEventListener('connect', (e) => {
    try {
      meta('connect', devMeta(e.device));
      attach(e.device);
    } catch (_e) { /* ignore */ }
  });
  navigator.hid.addEventListener('disconnect', (e) => {
    try {
      meta('disconnect', devMeta(e.device));
    } catch (_e) { /* ignore */ }
  });

  // 注入前站点已授权/已打开的设备：getDevices 能拿到，补挂 input 监听
  navigator.hid
    .getDevices()
    .then((devs) => {
      try {
        (devs || []).forEach(attach);
      } catch (_e) { /* ignore */ }
    })
    .catch(() => {});

  // ---- 导出 / 统计 / 打点 API ----------------------------------------------
  function jsonl() {
    return records.map((r) => JSON.stringify(r)).join('\n') + (records.length ? '\n' : '');
  }

  function json() {
    return JSON.stringify({
      meta: {
        tool: 'ATK.ChromaBridge Agent A observer.js',
        installedWall,
        exportedWall: new Date().toISOString(),
        url: location.href,
        userAgent: navigator.userAgent,
        target: {
          vendorId: '0x373B',
          productId: '0x12A6',
          usagePage: '0xFF60',
          usage: '0x0061',
        },
        recordCount: records.length,
      },
      records,
    });
  }

  function download(filename, text, mime) {
    const blob = new Blob([text], { type: mime });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = filename;
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 10000);
    exported = true;
    console.info(TAG, 'exported', filename, '(' + records.length + ' records)');
  }

  function stamp() {
    return new Date().toISOString().replace(/[:.]/g, '-');
  }

  function stats() {
    const out = records.filter((r) => r.dir === 'out');
    const breakdown = {};
    for (const r of out) {
      const cmd = r.cmdByte === null ? 'null' : '0x' + r.cmdByte.toString(16).padStart(2, '0');
      const k = 'reportId=' + r.reportId + ' len=' + r.byteLength + ' cmd=' + cmd;
      breakdown[k] = (breakdown[k] || 0) + 1;
    }
    const tNow = performance.now();
    const recent = out.filter((r) => tNow - r.tMs <= 5000);
    const frames20 = out.filter((r) => r.cmdByte === 0x20 && r.byteLength >= 384);
    return {
      installedWall,
      totalRecords: records.length,
      out: out.length,
      in: records.filter((r) => r.dir === 'in').length,
      featureOut: records.filter((r) => r.dir === 'feature-out').length,
      featureIn: records.filter((r) => r.dir === 'feature-in').length,
      meta: records.filter((r) => r.dir === 'meta').length,
      outBreakdown: breakdown,
      outPerSecLast5s: +(recent.length / 5).toFixed(2),
      candidate0x20FullFrames: frames20.length,
      exported,
    };
  }

  const api = {
    records,
    stats,
    jsonl,
    json,
    downloadJSONL() {
      download('atk-hub-capture-' + stamp() + '.jsonl', jsonl(), 'application/x-ndjson');
    },
    downloadJSON() {
      download('atk-hub-capture-' + stamp() + '.json', json(), 'application/json');
    },
    mark(label) {
      const r = meta('mark', { label: String(label) });
      console.info(TAG, 'mark @' + r.wallIso, label);
      return r;
    },
    frames0x20() {
      return records.filter((r) => r.dir === 'out' && r.cmdByte === 0x20);
    },
    clear() {
      records.length = 0;
      exported = false;
      console.info(TAG, 'records cleared');
    },
    allowClose: false, // 导出后置 true，关标签页不再弹确认
  };

  // 有未导出记录时，关页前弹确认，防止首批证据丢失
  window.addEventListener('beforeunload', (e) => {
    if (records.length > 0 && !exported && !api.allowClose) {
      e.preventDefault();
      e.returnValue = '';
    }
  });

  window.__ATK_OBS__ = api;
  meta('installed', { url: location.href, userAgent: navigator.userAgent });
  console.info(
    TAG,
    'installed (OBSERVE-ONLY). 常用命令:\n' +
      "  __ATK_OBS__.mark('界面操作说明')  // 打点对齐时间轴\n" +
      '  __ATK_OBS__.stats()               // 查看统计\n' +
      '  __ATK_OBS__.downloadJSONL()       // 导出原始报文\n' +
      '  __ATK_OBS__.frames0x20()          // 只看候选 0x20 帧'
  );
})();