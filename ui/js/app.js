// MainWindow controller: 1:1 parity with signal_route_gui.py
import { SIGNAL_SOURCE_OPTIONS, TABS, escapeHtml } from './fields.js';
import {
  ElementSearchWidget,
  FullSignalTableWidget,
  ResultTableWidget,
} from './tables.js';
import { StationMapController } from './station_map.js';
import { bindEndpointDialog } from './endpoint_dialog.js';
import { initUpdaterUI } from './updater.js';

const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);
const listen = (ev, cb) => window.__TAURI__.event.listen(ev, cb);

function formatNow() {
  const d = new Date();
  const p = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

class AppController {
  constructor({ software_rendering: softwareRendering } = {}) {
    this.endpoints = [];
    this.currentOutput = '';
    this.currentMapFile = '';
    this.lastRawSignalFile = '';
    this.lastStationCode = '';
    this.busy = false;
    this.activeTabIndex = null;
    this.tabScrolls = new Map();
    this.followLog = true;
    this.sideCollapsed = false;
    this.resultsFullscreen = false;
    this.pendingStation = null;
    this.pendingRoute = null;
    this.stationLookupTimer = null;
    this.stationCandidates = [];
    this.logDetectionVersion = 0;
    this.detectedLogSource = 'log_replay';
    this.logDetectionError = '';

    this.resultTables = {};
    this.tabButtons = [];
    this.tabPanes = [];

    this.bindElements();
    this.buildTabs();
    this.mapController = new StationMapController({
      showModal: (t, b) => this.showModal(t, b),
    }, { softwareRendering });
    this.bindEvents();
    this.bindQueryResultExportModal();
    initUpdaterUI();
    this.init();
  }

  bindElements() {
    const $ = (id) => document.getElementById(id);
    this.rootEl = $('root');
    this.statusPill = $('statusPill');
    this.sidePanel = $('sidePanel');
    this.splitterHandle = $('splitterHandle');
    this.sideToggleBtn = $('sideToggleBtn');
    this.sideExpandBtn = $('sideExpandBtn');
    this.fullscreenBtn = $('fullscreenBtn');
    this.openOutputBtn = $('openOutputBtn');

    this.sourceRadios = [...document.querySelectorAll('input[name="signalSource"]')];
    this.logFormatSelect = $('logFormatSelect');
    this.sourceCapability = $('sourceCapability');

    this.logPathRow = $('logPathRow');
    this.logPathLabel = $('logPathLabel');
    this.logPathInput = $('logPathInput');
    this.mapPathInput = $('mapPathInput');
    this.stationKeywordInput = $('stationKeywordInput');
    this.stationDropdownBtn = $('stationDropdownBtn');
    this.stationPopup = $('stationPopup');
    this.stationCodeInput = $('stationCodeInput');
    this.outputPathInput = $('outputPathInput');

    this.stationFilterWrap = $('stationFilterWrap');
    this.stationFilterCheck = $('stationFilterCheck');
    this.offlineCheckWrap = $('offlineCheckWrap');
    this.offlineCheck = $('offlineCheck');
    this.cachePathWrap = $('cachePathWrap');
    this.cachePathInput = $('cachePathInput');
    this.rawFullOnlyWrap = $('rawFullOnlyWrap');
    this.rawFullOnlyCheck = $('rawFullOnlyCheck');
    this.recordSourceWrap = $('recordSourceWrap');
    this.recordSourceInput = $('recordSourceInput');
    this.rawConfigPathWrap = $('rawConfigPathWrap');
    this.rawConfigPathInput = $('rawConfigPathInput');

    this.signalApiGroup = $('signalApiGroup');
    this.apiEndpointSelect = $('apiEndpointSelect');
    this.apiTimeInput = $('apiTimeInput');
    this.apiTimeNowBtn = $('apiTimeNowBtn');
    this.apiTimeCalBtn = $('apiTimeCalBtn');
    this.apiDatePicker = $('apiDatePicker');
    this.apiRangeInput = $('apiRangeInput');
    this.apiUserInput = $('apiUserInput');
    this.apiPasswordInput = $('apiPasswordInput');

    this.dbGroup = $('dbGroup');
    this.pgHostInput = $('pgHostInput');
    this.pgPortInput = $('pgPortInput');
    this.pgDbInput = $('pgDbInput');
    this.pgUserInput = $('pgUserInput');
    this.pgPasswordInput = $('pgPasswordInput');

    this.advancedCheck = $('advancedCheck');
    this.advancedContent = $('advancedContent');
    this.routeWindowInput = $('routeWindowInput');
    this.maxDepthInput = $('maxDepthInput');
    this.signalTimeoutInput = $('signalTimeoutInput');
    this.switchTimeoutInput = $('switchTimeoutInput');
    this.trackTimeoutInput = $('trackTimeoutInput');
    this.mapTextSizeInput = $('mapTextSizeInput');
    this.mapTextZoomInput = $('mapTextZoomInput');

    this.runButton = $('runButton');
    this.progressBar = $('progressBar');
    this.progressChunk = $('progressChunk');
    this.stageLabel = $('stageLabel');

    this.metricFrames = $('metricFrames');
    this.metricRoutes = $('metricRoutes');
    this.metricActual = $('metricActual');
    this.metricAnomalies = $('metricAnomalies');

    this.tabBar = $('tabBar');
    this.tabPanesHost = $('tabPanes');
    this.paneMap = $('pane-map');
    this.paneLog = $('pane-log');
    this.logView = $('logView');

    this.modalBackdrop = $('modalBackdrop');
    this.modalTitle = $('modalTitle');
    this.modalBody = $('modalBody');
    this.modalOkBtn = $('modalOkBtn');
  }

  buildTabs() {
    TABS.forEach((tab, index) => {
      const btn = document.createElement('button');
      btn.className = 'tab-btn' + (index === 0 ? ' active' : '');
      btn.textContent = tab.title;
      btn.onclick = () => this.switchTab(index);
      this.tabBar.appendChild(btn);
      this.tabButtons.push(btn);

      if (tab.kind === 'map') {
        this.tabPanes.push(this.paneMap);
      } else if (tab.kind === 'log') {
        this.tabPanes.push(this.paneLog);
      } else if (tab.kind === 'element_search') {
        this.elementSearch = new ElementSearchWidget(this.tabPanesHost, async (routeId) => {
          const rt = this.resultTables['进路分析'];
          if (rt && await rt.selectRouteById(routeId)) {
            this.switchTab(1);
          }
        });
        this.tabPanes.push(this.elementSearch.el);
      } else if (tab.kind === 'full_signal') {
        this.fullSignalTable = new FullSignalTableWidget(this.tabPanesHost);
        this.tabPanes.push(this.fullSignalTable.el);
      } else {
        const widget = new ResultTableWidget(tab.title, this.tabPanesHost, {
          onRowSelected: (row) => {
            if (tab.title === '进路分析') {
              this.pendingRoute = row;
            }
          },
          onRowActivated: (row) => {
            if (tab.title === '进路分析') {
              this.switchTab(1);
            }
          },
          onDeviceActivated: (row) => this.showAnomalyDevice(row),
        });
        this.resultTables[tab.title] = widget;
        this.tabPanes.push(widget.el);
      }
    });
    this.switchTab(0);
  }

  switchTab(index) {
    const changed = index !== this.activeTabIndex;
    if (changed) {
      const previousPane = this.tabPanes[this.activeTabIndex];
      if (previousPane) {
        const scrolls = [...previousPane.querySelectorAll('.table-wrap, .frozen-table-wrap, .text-browser, .signal-detail-view')]
          .map(el => [el, el.scrollTop, el.scrollLeft]);
        this.tabScrolls.set(previousPane, scrolls);
        if (TABS[this.activeTabIndex].kind === 'log') this.followLog = this.logAtBottom();
      }

      this.activeTabIndex = index;
      this.tabButtons.forEach((b, i) => b.classList.toggle('active', i === index));
      this.tabPanes.forEach((p, i) => p.classList.toggle('hidden', i !== index));
      this.mapController?.setVisible(TABS[index].kind === 'map');
      for (const [el, top, left] of this.tabScrolls.get(this.tabPanes[index]) ?? []) {
        el.scrollTop = top;
        el.scrollLeft = left;
      }
      if (TABS[index].kind === 'log' && this.followLog) this.logView.scrollTop = this.logView.scrollHeight;
    }

    const tab = TABS[index];
    if (tab.kind === 'table') {
      this.resultTables[tab.title]?.loadPendingCsv();
    } else if (tab.kind === 'element_search') {
      this.elementSearch?.loadPendingCsv();
    } else if (tab.kind === 'full_signal') {
      this.fullSignalTable?.loadPendingCsv();
    } else if (tab.kind === 'map') {
      if (this.pendingStation) {
        const { map_data, timeline, initial_frame, is_raw_replay } = this.pendingStation;
        this.pendingStation = null;
        this.mapController.loadStation(map_data, timeline, initial_frame);
        if (is_raw_replay && initial_frame) this.mapController.enterStationMode(initial_frame);
      }
      if (this.pendingRoute) {
        const row = this.pendingRoute;
        this.pendingRoute = null;
        this.mapController.highlightRoute(row);
      }
      requestAnimationFrame(() => {
        this.mapController.resize();
        this.mapController.refitActive();
      });
    }
  }

  bindEvents() {
    this.modalOkBtn.onclick = () => this.modalBackdrop.classList.add('hidden');
    this.modalBackdrop.onclick = (e) => {
      if (e.target === this.modalBackdrop) this.modalBackdrop.classList.add('hidden');
    };

    // Browse buttons
    document.querySelectorAll('.browse-btn').forEach((btn) => {
      btn.onclick = async () => {
        const mode = btn.dataset.pick;
        const target = document.getElementById(btn.dataset.target);
        const picked = await invoke('pick_path', { mode, current: target.value });
        if (picked) {
          target.value = picked;
          target.title = picked.replace(/; /g, '\n');
          target.dispatchEvent(new Event('input'));
        }
      };
    });

    // Clearable inputs
    document.querySelectorAll('.clear-btn[data-clear]').forEach((btn) => {
      const target = document.getElementById(btn.dataset.clear);
      const sync = () => btn.classList.toggle('has-value', !!target.value);
      target.addEventListener('input', sync);
      btn.onclick = () => {
        target.value = '';
        sync();
        target.dispatchEvent(new Event('input'));
      };
    });

    // Signal source & format changes
    this.sourceRadios.forEach((r) =>
      r.addEventListener('change', () => this.onLogPathChanged())
    );
    this.logFormatSelect.addEventListener('change', () => this.onLogPathChanged());
    this.logPathInput.addEventListener('input', () => this.onLogPathChanged());
    this.offlineCheck.addEventListener('change', () => this.syncOfflineVisibility());
    this.rawConfigPathInput.addEventListener('input', () => this.onRawConfigChanged());
    this.mapPathInput.addEventListener('input', () => this.onRawConfigChanged());

    // API controls
    bindEndpointDialog({
      invoke,
      getEndpoints: () => this.endpoints,
      getSelectedKey: () => this.apiEndpointSelect.value,
      apply: async (items, key) => {
        this.setEndpoints(items, key);
        try {
          const settings = await invoke('load_settings');
          settings.signal_api_endpoint_key = this.apiEndpointSelect.value;
          settings.signal_api_user = this.apiUserInput.value;
          await invoke('save_settings', { settings });
        } catch (err) {
          this.appendLog(escapeHtml(`局点已更新，但无法记住当前选择：${err}`));
        }
      },
    });
    this.apiEndpointSelect.addEventListener('change', () => this.applySelectedEndpoint());
    this.apiTimeNowBtn.onclick = () => {
      this.apiTimeInput.value = formatNow();
    };
    this.apiTimeInput.addEventListener('blur', () => {
      if (!this.apiTimeInput.value.trim()) this.apiTimeInput.value = formatNow();
    });
    this.apiTimeCalBtn.onclick = () => {
      const cur = this.apiTimeInput.value.trim().replace(' ', 'T');
      if (cur.length >= 16) this.apiDatePicker.value = cur.slice(0, 19);
      this.apiDatePicker.showPicker?.();
    };
    this.apiDatePicker.addEventListener('change', () => {
      if (this.apiDatePicker.value) {
        const v = this.apiDatePicker.value.replace('T', ' ');
        this.apiTimeInput.value = v.length === 16 ? v + ':00' : v;
      }
    });

    // Advanced toggle & live map text options
    this.advancedCheck.addEventListener('change', () => {
      this.advancedContent.classList.toggle('hidden', !this.advancedCheck.checked);
    });
    const applyTextOpts = () => {
      const sz = Number(this.mapTextSizeInput.value);
      const zoom = Number(this.mapTextZoomInput.value);
      if (sz > 0 && zoom > 0) this.mapController.setTextOptions(sz, zoom);
    };
    this.mapTextSizeInput.addEventListener('change', applyTextOpts);
    this.mapTextZoomInput.addEventListener('change', applyTextOpts);

    // Side panel collapse/expand & splitter drag
    this.sideToggleBtn.onclick = () => this.setSideCollapsed(true);
    this.sideExpandBtn.onclick = () => this.setSideCollapsed(false);
    this.splitterHandle.addEventListener('mousedown', (e) => {
      e.preventDefault();
      const startX = e.clientX;
      const onMove = (ev) => {
        if (this.sideCollapsed && ev.clientX - startX > 36) {
          this.setSideCollapsed(false);
        } else if (!this.sideCollapsed && startX - ev.clientX > 120) {
          this.setSideCollapsed(true);
        }
      };
      const onUp = () => {
        window.removeEventListener('mousemove', onMove);
        window.removeEventListener('mouseup', onUp);
      };
      window.addEventListener('mousemove', onMove);
      window.addEventListener('mouseup', onUp);
    });

    // Fullscreen & Esc exit
    this.fullscreenBtn.onclick = () => this.toggleFullscreen();
    window.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && this.resultsFullscreen) {
        this.toggleFullscreen(false);
      }
    });

    // Station fuzzy search (300ms debounce, Enter immediate)
    this.stationKeywordInput.addEventListener('input', () => {
      clearTimeout(this.stationLookupTimer);
      const q = this.stationKeywordInput.value.trim();
      if (!q) {
        this.stationPopup.classList.add('hidden');
        return;
      }
      this.stationLookupTimer = setTimeout(() => this.lookupStation(q), 300);
    });
    this.stationKeywordInput.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') {
        e.preventDefault();
        clearTimeout(this.stationLookupTimer);
        const q = this.stationKeywordInput.value.trim();
        if (q) this.lookupStation(q);
      }
    });
    this.stationDropdownBtn.onclick = (e) => {
      e.stopPropagation();
      if (this.stationCandidates.length) {
        this.stationPopup.classList.toggle('hidden');
      } else if (this.stationKeywordInput.value.trim()) {
        this.lookupStation(this.stationKeywordInput.value.trim());
      }
    };
    document.addEventListener('click', (e) => {
      if (!e.target.closest('.combobox-wrap')) {
        this.stationPopup.classList.add('hidden');
      }
    });

    // Action buttons
    this.runButton.onclick = () => this.startAnalysis();
    this.openOutputBtn.onclick = () => {
      if (this.currentOutput) invoke('open_output_dir', { path: this.currentOutput });
    };

    listen('analysis-stage', (event) => {
      const msg = String(event.payload || '');
      this.stageLabel.textContent = msg;
      this.appendLog(escapeHtml(msg));
    });
  }

  async init() {
    try {
      this.setEndpoints(await invoke('get_endpoints'), 'gt_gw');
    } catch (error) {
      this.appendLog(escapeHtml(`读取局点配置失败：${error}`));
    }

    try {
      const s = await invoke('load_settings');
      this.restoreSettings(s);
    } catch {
      this.apiTimeInput.value = formatNow();
      this.onSignalSourceChanged();
    }
    document.getElementById('endpointConfigBtn').disabled = false;
  }

  restoreSettings(s) {
    this.logPathInput.value = s.log_path || '';
    this.mapPathInput.value = s.map_path || '';
    this.outputPathInput.value = s.output_path || 'signal_route_output';
    this.stationCodeInput.value = s.station_code || '';
    this.stationFilterCheck.checked = s.filter_station_logs !== false;
    this.offlineCheck.checked = !!s.use_offline_code_map;
    this.cachePathInput.value = s.cache_path || '';
    this.rawConfigPathInput.value = s.raw_signal_config || '';
    this.recordSourceInput.value = s.record_source || '';
    this.rawFullOnlyCheck.checked = !!s.raw_signal_full_only;

    let src = s.signal_source || 'signal_api';
    let fmt = s.log_format || 'auto';
    if (['tdcs', 'whole_pack_hex', 'record'].includes(src)) {
      fmt = src;
      src = 'log_replay';
    }
    const radio = this.sourceRadios.find((r) => r.value === src) || this.sourceRadios[0];
    radio.checked = true;
    this.logFormatSelect.value = fmt;

    this.pgHostInput.value = s.pg_host || '10.0.1.187';
    this.pgPortInput.value = s.pg_port || '5432';
    this.pgDbInput.value = s.pg_db || 'teee_signal_dc';
    this.pgUserInput.value = s.pg_user || 'postgres';
    this.routeWindowInput.value = s.route_window || '300';
    this.maxDepthInput.value = s.max_depth || '128';
    this.signalTimeoutInput.value = s.signal_timeout || '300';
    this.switchTimeoutInput.value = s.switch_timeout || '10';
    this.trackTimeoutInput.value = s.track_timeout || '600';
    this.mapTextSizeInput.value = s.map_text_size || '8';
    this.mapTextZoomInput.value = s.map_text_visibility_zoom || '1500';
    this.mapController.setTextOptions(
      Number(this.mapTextSizeInput.value) || 8,
      Number(this.mapTextZoomInput.value) || 1500
    );

    if (this.endpoints.length) {
      this.setEndpoints(this.endpoints, s.signal_api_endpoint_key);
      const activeEp = this.endpoints[this.apiEndpointSelect.selectedIndex];
      if (s.signal_api_user && activeEp.key === s.signal_api_endpoint_key) {
        this.apiUserInput.value = s.signal_api_user;
      }
    }
    this.apiTimeInput.value = s.signal_api_time || formatNow();
    this.apiRangeInput.value = String(s.signal_api_range_minutes || 30);

    document.querySelectorAll('.clear-btn[data-clear]').forEach((btn) => {
      const target = document.getElementById(btn.dataset.clear);
      btn.classList.toggle('has-value', !!target?.value);
    });
    this.onLogPathChanged();
  }

  collectSettings() {
    const radioVal =
      this.sourceRadios.find((r) => r.checked)?.value || 'signal_api';
    return {
      signal_source: radioVal,
      log_format: this.logFormatSelect.value,
      log_path: this.logPathInput.value.trim(),
      map_path: this.mapPathInput.value.trim(),
      station_code: this.stationCodeInput.value.trim(),
      output_path: this.outputPathInput.value.trim(),
      filter_station_logs: this.stationFilterCheck.checked,
      use_offline_code_map: this.offlineCheck.checked,
      cache_path: this.cachePathInput.value.trim(),
      raw_signal_full_only: this.rawFullOnlyCheck.checked,
      raw_signal_config: this.rawConfigPathInput.value.trim(),
      record_source: this.recordSourceInput.value.trim(),
      signal_api_endpoint_key: this.apiEndpointSelect.value || '',
      signal_api_time: this.apiTimeInput.value.trim(),
      signal_api_range_minutes: Number(this.apiRangeInput.value) || 30,
      signal_api_user: this.apiUserInput.value.trim(),
      pg_host: this.pgHostInput.value.trim(),
      pg_port: this.pgPortInput.value.trim(),
      pg_db: this.pgDbInput.value.trim(),
      pg_user: this.pgUserInput.value.trim(),
      route_window: this.routeWindowInput.value.trim(),
      max_depth: this.maxDepthInput.value.trim(),
      signal_timeout: this.signalTimeoutInput.value.trim(),
      switch_timeout: this.switchTimeoutInput.value.trim(),
      track_timeout: this.trackTimeoutInput.value.trim(),
      map_text_size: this.mapTextSizeInput.value.trim(),
      map_text_visibility_zoom: this.mapTextZoomInput.value.trim(),
    };
  }

  setEndpoints(items, selectedKey) {
    this.endpoints = items;
    this.apiEndpointSelect.replaceChildren(...items.map(ep => new Option(ep.name, ep.key)));
    const selected = items.find(ep => ep.key === selectedKey) || items.find(ep => ep.key === 'gt_gw') || items[0];
    this.apiEndpointSelect.value = selected?.key || '';
    this.applySelectedEndpoint();
  }

  applySelectedEndpoint() {
    const ep = this.endpoints[this.apiEndpointSelect.selectedIndex];
    this.apiEndpointSelect.title = ep?.url || '';
    this.apiUserInput.value = ep?.username || '';
    this.apiPasswordInput.value = ep?.password || '';
  }

  parseLogPaths() {
    return this.logPathInput.value
      .split(/[\n;]/)
      .map((s) => s.trim())
      .filter(Boolean);
  }

  async onLogPathChanged() {
    const request = ++this.logDetectionVersion;
    const radioVal = this.sourceRadios.find((r) => r.checked)?.value;
    if (radioVal === 'log_replay' && this.logFormatSelect.value === 'auto') {
      const paths = this.parseLogPaths();
      if (paths.length) {
        this.detectedLogSource = 'log_replay';
        this.logDetectionError = '';
        this.onSignalSourceChanged();
        try {
          const source = await invoke('detect_log_format', { paths });
          if (request !== this.logDetectionVersion) return;
          this.detectedLogSource = source;
          this.logDetectionError = '';
        } catch (err) {
          if (request !== this.logDetectionVersion) return;
          this.detectedLogSource = 'log_replay';
          this.logDetectionError = String(err);
        }
      } else {
        this.detectedLogSource = 'log_replay';
        this.logDetectionError = '';
      }
    }
    this.onSignalSourceChanged();
  }

  resolvedSignalSource() {
    const radioVal =
      this.sourceRadios.find((r) => r.checked)?.value || 'signal_api';
    if (radioVal !== 'log_replay') return radioVal;
    const fmt = this.logFormatSelect.value;
    if (fmt !== 'auto') return fmt;
    const paths = this.parseLogPaths();
    if (!paths.length && this.rawConfigPathInput.value.trim().toLowerCase().endsWith('.ini')) {
      return 'whole_pack_hex';
    }
    return this.detectedLogSource || 'log_replay';
  }

  onSignalSourceChanged() {
    const radioVal =
      this.sourceRadios.find((r) => r.checked)?.value || 'signal_api';
    const combined = radioVal === 'log_replay';
    this.logFormatSelect.classList.toggle('hidden', !combined);

    const source = this.resolvedSignalSource();
    const api = source === 'signal_api';
    const raw = source === 'whole_pack_hex' || source === 'record';
    const localStates = source === 'yd' || source === 'tdcs';

    if (this.logDetectionError && combined && this.logFormatSelect.value === 'auto') {
      this.sourceCapability.textContent = this.logDetectionError;
    } else {
      const [label, desc] = SIGNAL_SOURCE_OPTIONS[source] || SIGNAL_SOURCE_OPTIONS.log_replay;
      this.sourceCapability.textContent =
        (combined && source !== 'log_replay' ? `已识别：${label}\n` : '') + desc;
    }

    this.signalApiGroup.classList.toggle('hidden', !api);
    this.logPathRow.classList.toggle('hidden', api);
    this.logPathInput.placeholder =
      {
        yd: 'replayYDSignal 日志；可多选并按时间拼接',
        tdcs: 'update cache 状态日志；可多选并按时间拼接',
        whole_pack_hex: 'whole_pack_hex 完整报文日志',
        record: '收到监测互联互通全量数据包的 Record 日志',
      }[source] || '选择 TDCS、whole_pack_hex 或 Record 日志；自动识别格式';

    this.rawConfigPathWrap.classList.toggle('hidden', !raw);
    this.recordSourceWrap.classList.toggle('hidden', source !== 'record');
    this.rawFullOnlyWrap.classList.toggle('hidden', source !== 'whole_pack_hex');
    this.stationFilterWrap.classList.toggle('hidden', !localStates);
    this.offlineCheckWrap.classList.toggle('hidden', !localStates);
    this.syncOfflineVisibility();
    if (raw) this.onRawConfigChanged();
  }

  syncOfflineVisibility() {
    const source = this.resolvedSignalSource();
    const localStates = source === 'yd' || source === 'tdcs';
    const offline = this.offlineCheck.checked;
    this.cachePathWrap.classList.toggle('hidden', !(localStates && offline));
    this.dbGroup.classList.toggle('hidden', !(localStates && !offline));
  }

  async onRawConfigChanged() {
    const cfg = this.rawConfigPathInput.value.trim();
    if (!cfg) return;
    try {
      const matches = await invoke('match_config_stations', {
        configPath: cfg,
        mapDir: this.mapPathInput.value.trim(),
      });
      if (matches && matches.length === 1) {
        const st = matches[0];
        this.stationCodeInput.value = st.station_code;
        this.stationKeywordInput.value = st.name;
        this.stageLabel.textContent = `已按配置匹配站场：${st.name}`;
      }
    } catch {
      // Ignore partial path edits
    }
  }

  async lookupStation(keyword) {
    try {
      const res = await invoke('lookup_stations', { keyword });
      if (this.stationKeywordInput.value.trim() !== keyword) return;
      this.stationCandidates = res.stations || [];
      this.stationPopup.innerHTML = '';
      if (this.stationCandidates.length) {
        for (const st of this.stationCandidates) {
          const item = document.createElement('div');
          item.className = 'combo-item';
          const name = st.name || '未命名站场';
          item.textContent = `${name}（${st.code}，站码 ${st.station_code}）`;
          item.onclick = () => {
            this.stationKeywordInput.value = item.textContent;
            this.stationCodeInput.value = st.station_code;
            this.stationPopup.classList.add('hidden');
          };
          this.stationPopup.appendChild(item);
        }
        this.stationPopup.classList.remove('hidden');
        this.stationKeywordInput.title = '';
      } else {
        this.stationPopup.classList.add('hidden');
        this.stationKeywordInput.title = '未找到匹配站场，请继续输入名称或编码';
      }
      if (res.notice) {
        this.stageLabel.textContent = res.notice;
      } else if (this.stageLabel.textContent.startsWith('站场查询失败')) {
        this.stageLabel.textContent = `找到 ${this.stationCandidates.length} 个匹配站场`;
      }
    } catch (err) {
      this.stationKeywordInput.title = '站场查询失败：' + err;
      this.stageLabel.textContent = '站场查询失败，请继续输入或按回车重试：' + err;
    }
  }

  setSideCollapsed(collapsed) {
    this.sideCollapsed = collapsed;
    this.sidePanel.classList.toggle('collapsed', collapsed);
    this.sideExpandBtn.classList.toggle('hidden', !collapsed);
    requestAnimationFrame(() => this.mapController.resize());
  }

  async toggleFullscreen(force) {
    const next = typeof force === 'boolean' ? force : !this.resultsFullscreen;
    this.resultsFullscreen = next;
    this.rootEl.classList.toggle('results-fullscreen', next);
    this.fullscreenBtn.textContent = next ? '❐ 退出全屏' : '⛶ 全屏展示';
    this.fullscreenBtn.title = next ? '退出全屏（Esc）' : '全屏显示分析结果（Esc 退出）';
    try {
      await invoke('set_window_fullscreen', { fullscreen: next });
    } catch {}
    requestAnimationFrame(() => {
      this.mapController.resize();
      this.mapController.refitActive();
    });
  }

  setStatus(text, cls) {
    this.statusPill.textContent = text;
    this.statusPill.className = `status-pill ${cls}`;
  }

  logAtBottom() {
    return this.logView.scrollHeight - this.logView.clientHeight - this.logView.scrollTop <= 1;
  }

  appendLog(html) {
    const showLatest = TABS[this.activeTabIndex]?.kind === 'log' && this.logAtBottom();
    const div = document.createElement('div');
    div.innerHTML = html;
    this.logView.appendChild(div);
    if (showLatest) this.logView.scrollTop = this.logView.scrollHeight;
  }

  showModal(title, body) {
    this.modalTitle.textContent = title;
    this.modalBody.textContent = body;
    this.modalBackdrop.classList.remove('hidden');
  }

  positiveNum(input, label, isInt = false) {
    const val = isInt ? parseInt(input.value.trim(), 10) : parseFloat(input.value.trim());
    if (!Number.isFinite(val) || val <= 0) {
      throw new Error(`${label}必须是大于 0 的数字`);
    }
    return val;
  }

  validateRequest() {
    const source = this.resolvedSignalSource();
    const apiMode = source === 'signal_api';
    const rawMode = source === 'whole_pack_hex' || source === 'record';
    const logs = apiMode ? [] : this.parseLogPaths();
    const mapDir = this.mapPathInput.value.trim();
    const outputDir = this.outputPathInput.value.trim();
    const rawConfig = rawMode ? this.rawConfigPathInput.value.trim() : '';
    const digitMapping = rawMode && rawConfig.toLowerCase().endsWith('.ini');

    if (this.logDetectionError && source === 'log_replay') {
      throw new Error(this.logDetectionError);
    }
    if (!apiMode && !logs.length && !digitMapping) {
      throw new Error('请至少选择一份信号日志');
    }
    if (source === 'log_replay') {
      throw new Error('未识别到日志格式，请检查日志内容或在日志格式中选择 TDCS、互通报文、Record');
    }
    if (!mapDir) throw new Error('请选择有效的地图文件夹');
    if (!outputDir) throw new Error('请选择结果输出目录');
    if (rawMode && !rawConfig) {
      throw new Error('请选择有效的原始信号配置 JSON 或 Digit INI');
    }

    const station = this.stationCodeInput.value.trim();
    if (!/^\d{7}$/.test(station)) {
      throw new Error('请输入7位数字站码，例如 0923483');
    }

    const ep = apiMode ? this.endpoints[this.apiEndpointSelect.selectedIndex] : null;
    if (apiMode && (!ep || !ep.url)) {
      throw new Error('请选择信号回放局点');
    }
    const offline = (source === 'yd' || source === 'tdcs') && this.offlineCheck.checked;
    const cachePath = offline ? this.cachePathInput.value.trim() : '';
    if (offline && !cachePath) {
      throw new Error('离线模式下请选择有效的 code_map_cache.json');
    }

    const textSize = this.positiveNum(this.mapTextSizeInput, '平面图文字基准字号');
    const textZoom = this.positiveNum(this.mapTextZoomInput, '文字显隐缩放阈值');
    this.mapController.setTextOptions(textSize, textZoom);

    return {
      signal_source: source,
      logs,
      map_dir: mapDir,
      map_subdir: ep?.map_subdir || '',
      station_code: station,
      output_dir: outputDir,
      filter_station_logs: this.stationFilterCheck.checked && (source === 'yd' || source === 'tdcs'),
      use_offline_code_map: offline,
      cache_path: cachePath,
      raw_signal_config: rawConfig,
      record_source: source === 'record' ? this.recordSourceInput.value.trim() : '',
      raw_signal_full_only:
        source === 'record' || (rawMode && this.rawFullOnlyCheck.checked),
      signal_api_url: ep?.url || '',
      signal_api_name: ep?.name || '',
      signal_api_time: this.apiTimeInput.value.trim() || formatNow(),
      signal_api_range_minutes: Math.max(1, parseInt(this.apiRangeInput.value, 10) || 30),
      signal_api_user: apiMode ? this.apiUserInput.value.trim() : '',
      signal_api_password: apiMode ? this.apiPasswordInput.value : '',
      pg_host: this.pgHostInput.value.trim(),
      pg_port: apiMode || rawMode || offline ? 5432 : this.positiveNum(this.pgPortInput, '端口', true),
      pg_db: this.pgDbInput.value.trim(),
      pg_user: this.pgUserInput.value.trim(),
      pg_password: this.pgPasswordInput.value,
      route_window: this.positiveNum(this.routeWindowInput, '占用匹配窗口', true),
      max_route_depth: this.positiveNum(this.maxDepthInput, '拓扑最大深度', true),
      signal_open_timeout: this.positiveNum(this.signalTimeoutInput, '信号开放超时', true),
      switch_transition_timeout: this.positiveNum(this.switchTimeoutInput, '道岔转换超时', true),
      track_occupied_timeout: this.positiveNum(this.trackTimeoutInput, '轨道占用超时', true),
    };
  }

  async startAnalysis() {
    if (this.busy) return;
    let req;
    try {
      req = this.validateRequest();
    } catch (err) {
      this.showModal('配置不完整', err.message || String(err));
      return;
    }

    invoke('save_settings', { settings: this.collectSettings() }).catch(() => {});

    this.busy = true;
    this.runButton.disabled = true;
    this.openOutputBtn.disabled = true;
    this.progressBar.classList.add('indeterminate');
    this.progressChunk.style.width = '';
    this.setStatus('分析中', 'status-running');
    this.stageLabel.textContent = '正在启动分析任务…';
    this.tabScrolls.delete(this.paneLog);
    this.followLog = true;
    this.logView.innerHTML = '';
    this.appendLog('<b>任务已启动</b>');
    this.appendLog(`信号来源：${escapeHtml(SIGNAL_SOURCE_OPTIONS[req.signal_source]?.[0] || req.signal_source)}`);
    if (req.signal_api_url) {
      this.appendLog(
        `信号回放接口：${escapeHtml(req.signal_api_name)}（${escapeHtml(req.signal_api_url)}），中心时间 ${escapeHtml(req.signal_api_time)} ±${req.signal_api_range_minutes} 分钟`
      );
    } else {
      this.appendLog(`日志：共 ${req.logs.length} 份，按时间自动拼接`);
      req.logs.forEach((f, i) => this.appendLog(`　${i + 1}. ${escapeHtml(f)}`));
    }
    this.appendLog(`输出：${escapeHtml(req.output_dir)}`);

    try {
      const res = await invoke('start_analysis', { req });
      this.onAnalysisSuccess(res);
    } catch (err) {
      this.onAnalysisFailure(String(err));
    } finally {
      this.busy = false;
      this.runButton.disabled = false;
      this.progressBar.classList.remove('indeterminate');
    }
  }

  onAnalysisSuccess(res) {
    this.currentOutput = res.output_dir;
    this.currentMapFile = res.map_file;
    this.lastRawSignalFile = res.raw_signal_file || '';
    this.lastStationCode = res.station_prefix || '';
    this.progressChunk.style.width = '100%';
    this.openOutputBtn.disabled = false;
    this.setStatus('分析完成', 'status-done');
    this.stageLabel.textContent = res.mapping_only && res.mapping_message
      ? res.mapping_message
      : '分析完成，可浏览结果';

    this.metricFrames.textContent = Number(res.frames_metric || 0).toLocaleString();
    this.metricRoutes.textContent = Number(res.routes_metric || 0).toLocaleString();
    this.metricActual.textContent = Number(res.actual_metric || 0).toLocaleString();
    this.metricAnomalies.textContent = Number(res.anomalies_metric || 0).toLocaleString();

    const sep = this.currentOutput.includes('\\') ? '\\' : '/';
    const join = (file) => `${this.currentOutput}${sep}${file}`;

    for (const [index, tab] of TABS.entries()) {
      if (tab.kind !== 'log') this.tabScrolls.delete(this.tabPanes[index]);
      if (tab.kind === 'table') {
        this.resultTables[tab.title].deferCsv(join(tab.file));
      }
    }
    this.elementSearch.deferCsv(join('route_element_index.csv'));
    this.fullSignalTable.deferCsv(join('full_signal_by_time.csv'));

    this.pendingStation = res.map_data ? res : null;
    this.pendingRoute = null;
    this.mapController.stopRoutePlayback();
    this.mapController.stopStationPlayback();
    if (res.map_error) {
      this.appendLog(
        `<span style="color:#b26a00"><b>平面图载入失败：</b>${escapeHtml(res.map_error)}</span>`
      );
    }

    this.appendLog('<span style="color:#087f5b"><b>分析成功。</b></span>');
    this.appendLog(`<pre>${escapeHtml(JSON.stringify(res.summary, null, 2))}</pre>`);
    if (res.mapping_only && res.mapping_message) {
      this.appendLog(escapeHtml(res.mapping_message));
    }

    if (res.is_raw_replay && res.initial_frame) {
      this.switchTab(1);
    } else if (res.mapping_only) {
      this.switchTab(6); // 要素映射
    } else {
      this.switchTab(0); // 进路分析
    }
  }

  onAnalysisFailure(message) {
    this.progressChunk.style.width = '0%';
    this.setStatus('分析失败', 'status-error');
    this.stageLabel.textContent = message;
    this.appendLog(`<span style="color:#b42318"><b>分析失败：</b>${escapeHtml(message)}</span>`);
    this.switchTab(TABS.length - 1);
    this.showModal('分析失败', message);
  }

  showAnomalyDevice(row) {
    const cat = String(row.category || '');
    const mapType = { signal: '信号机', switch: '道岔', track: '轨道电路' }[
      row.element_type || row.map_type
    ];
    const featureType =
      mapType ||
      (cat.includes('信号')
        ? '信号机'
        : cat.includes('道岔')
          ? '道岔'
          : cat.includes('轨道')
            ? '轨道电路'
            : '');
    const code = String(row.element_code || row.object_code || '');
    const name = String(row.element_name || row.object_name || row.map_name || row.device || '');
    const stationCode = String(row.station_code || '');
    this.pendingRoute = null;
    this.switchTab(1);
    requestAnimationFrame(() => {
      this.mapController.highlightFeature(code, name, featureType, stationCode);
    });
  }

  bindQueryResultExportModal() {
    const $ = (id) => document.getElementById(id);
    const openBtn = $('exportQueryResultBtn');
    const backdrop = $('qrModalBackdrop');
    if (!openBtn || !backdrop) return;

    const inputEl = $('qrInputPath');
    const outputEl = $('qrOutputPath');
    const stationEl = $('qrStationCode');
    const offlineEl = $('qrOfflineCheck');
    const cacheRow = $('qrCacheRow');
    const cacheEl = $('qrCachePath');
    const dbRow = $('qrDbRow');
    const pgHostEl = $('qrPgHost');
    const pgPortEl = $('qrPgPort');
    const pgDbEl = $('qrPgDb');
    const pgUserEl = $('qrPgUser');
    const pgPassEl = $('qrPgPassword');
    const unmappedEl = $('qrIncludeUnmapped');
    const statusEl = $('qrStatusText');
    const openDirBtn = $('qrOpenDirBtn');
    const cancelBtn = $('qrCancelBtn');
    const runBtn = $('qrRunBtn');
    let lastOutputDir = '';

    const syncCodeMapSource = () => {
      const offline = offlineEl.checked;
      cacheRow.classList.toggle('hidden', !offline);
      dbRow.classList.toggle('hidden', offline);
    };

    const showQrStatus = (text, kind = '') => {
      statusEl.textContent = text;
      statusEl.className = `qr-status-text${kind ? ` ${kind}` : ''}`;
      statusEl.classList.remove('hidden');
    };

    openBtn.addEventListener('click', () => {
      offlineEl.checked = this.offlineCheck?.checked ?? false;
      cacheEl.value = this.cachePathInput?.value || '';
      pgHostEl.value = this.pgHostInput?.value || '10.0.1.187';
      pgPortEl.value = this.pgPortInput?.value || '5432';
      pgDbEl.value = this.pgDbInput?.value || 'teee_signal_dc';
      pgUserEl.value = this.pgUserInput?.value || 'postgres';
      if (!pgPassEl.value && this.pgPasswordInput?.value) {
        pgPassEl.value = this.pgPasswordInput.value;
      }
      syncCodeMapSource();
      openDirBtn.classList.add('hidden');
      if (this.lastRawSignalFile) {
        inputEl.value = this.lastRawSignalFile;
        inputEl.dispatchEvent(new Event('input'));
        if (!outputEl.value.trim() && this.currentOutput) {
          const sep = this.currentOutput.includes('\\') ? '\\' : '/';
          const base = this.currentOutput.replace(/[\\/]+$/, '');
          const prefix = this.lastStationCode || 'signal';
          outputEl.value = `${base}${sep}${prefix}_query_result.txt`;
          outputEl.dispatchEvent(new Event('input'));
        }
        showQrStatus('已自动关联本次「信号回放接口」查询结果，可直接导出，或浏览选择其他信号文件。');
      } else {
        statusEl.classList.add('hidden');
      }
      backdrop.classList.remove('hidden');
    });

    offlineEl.addEventListener('change', syncCodeMapSource);
    cancelBtn.addEventListener('click', () => backdrop.classList.add('hidden'));
    backdrop.addEventListener('click', (e) => {
      if (e.target === backdrop) backdrop.classList.add('hidden');
    });

    openDirBtn.addEventListener('click', () => {
      if (lastOutputDir) {
        invoke('open_output_dir', { path: lastOutputDir }).catch(() => {});
      }
    });

    runBtn.addEventListener('click', async () => {
      const inputPath = inputEl.value.trim();
      if (!inputPath) {
        showQrStatus('请先选择下载的信号数据文件。', 'error');
        return;
      }
      runBtn.disabled = true;
      openDirBtn.classList.add('hidden');
      showQrStatus('正在读取码位并生成 query_result 文件…');
      try {
        const res = await invoke('export_query_result', {
          req: {
            input_path: inputPath,
            output_path: outputEl.value.trim(),
            station_code: stationEl.value.trim(),
            use_offline_code_map: offlineEl.checked,
            cache_path: cacheEl.value.trim(),
            include_unmapped: unmappedEl.checked,
            pg_host: pgHostEl.value.trim() || '10.0.1.187',
            pg_port: Number(pgPortEl.value) || 5432,
            pg_db: pgDbEl.value.trim() || 'teee_signal_dc',
            pg_user: pgUserEl.value.trim() || 'postgres',
            pg_password: pgPassEl.value,
          },
        });
        const sepIdx = Math.max(res.output_path.lastIndexOf('/'), res.output_path.lastIndexOf('\\'));
        lastOutputDir = sepIdx > 0 ? res.output_path.slice(0, sepIdx) : '.';
        openDirBtn.classList.remove('hidden');
        showQrStatus(
          `导出成功：共 ${res.rows} 行（站码 ${res.stations.join('、')}，信号 ${res.signal_count} / 道岔 ${res.switch_count} / 区段 ${res.track_count}）\n输出路径：${res.output_path}`,
          'ok'
        );
      } catch (err) {
        showQrStatus(`导出失败：${err}`, 'error');
      } finally {
        runBtn.disabled = false;
      }
    });
  }
}

window.addEventListener('DOMContentLoaded', async () => {
  const info = await invoke('get_app_info').catch(() => ({}));
  window.__APP__ = new AppController(info);
});
