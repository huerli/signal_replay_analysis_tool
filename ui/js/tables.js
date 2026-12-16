// ResultTable, ElementSearchPanel, and FullSignalTable (1:1 Qt widgets parity)
import { FIELD_TITLES, ROUTE_TABLE_FIELDS, escapeHtml } from './fields.js';

const RESULT_PAGE_SIZE = 100;

function addResultPager(toolbar, table) {
  const previous = document.createElement('button');
  const next = document.createElement('button');
  previous.className = next.className = 'btn-secondary btn-sm hidden';
  previous.textContent = '上一页';
  next.textContent = '下一页';
  previous.onclick = () => table.renderPage(table.page - 1);
  next.onclick = () => table.renderPage(table.page + 1);
  toolbar.append(previous, next);
  return (page, total) => {
    const pages = Math.max(1, Math.ceil(total / RESULT_PAGE_SIZE));
    previous.classList.toggle('hidden', pages === 1);
    next.classList.toggle('hidden', pages === 1);
    previous.disabled = page === 0;
    next.disabled = page + 1 >= pages;
    table.countLabel.textContent = pages === 1
      ? `${total.toLocaleString()} 条`
      : `${total.toLocaleString()} 条 · 第 ${page + 1}/${pages} 页`;
  };
}

function invoke(cmd, args) {
  return window.__TAURI__.core.invoke(cmd, args);
}

export class ResultTableWidget {
  constructor(name, container, callbacks) {
    this.name = name;
    this.callbacks = callbacks || {};
    this.rows = [];
    this.headers = [];
    this.tableHeaders = [];
    this.filtered = [];
    this.page = 0;
    this.selectedRowIndex = -1;
    this.pendingPath = null;
    this.loadVersion = 0;
    this.sortCol = -1;
    this.sortAsc = true;

    this.el = document.createElement('div');
    this.el.className = 'tab-pane hidden';
    container.appendChild(this.el);

    if (name === '要素映射') {
      const hint = document.createElement('div');
      hint.className = 'muted';
      hint.textContent =
        'Digit模式：对照地图、Digit与同目录CONDLL。物理引用核对名称和AD；逻辑引用单独标记。点击要素名称定位，选中行查看完整引用（码位从0起）。';
      this.el.appendChild(hint);
    }

    const toolbar = document.createElement('div');
    toolbar.className = 'table-toolbar';

    const searchWrap = document.createElement('div');
    searchWrap.className = 'clearable-input search-wrap';
    this.searchInput = document.createElement('input');
    this.searchInput.type = 'text';
    this.searchInput.placeholder = '搜索当前表格…';
    const clearBtn = document.createElement('button');
    clearBtn.className = 'clear-btn';
    clearBtn.textContent = '×';
    clearBtn.onclick = () => {
      this.searchInput.value = '';
      clearBtn.classList.remove('has-value');
      this.applyFilter();
    };
    this.searchInput.addEventListener('input', () => {
      clearBtn.classList.toggle('has-value', !!this.searchInput.value);
      this.applyFilter();
    });
    searchWrap.append(this.searchInput, clearBtn);
    toolbar.appendChild(searchWrap);

    this.kindFilter = document.createElement('select');
    this.kindFilter.className = 'control-select';
    if (name === '进路分析') {
      ['全部判定', '实际走行进路', '候选进路', '未解析'].forEach((v) =>
        this.kindFilter.add(new Option(v, v))
      );
    } else if (name === '要素映射') {
      ['全部状态', '需核对', '一致', '物理引用覆盖（有补充）', '未核验'].forEach((v) =>
        this.kindFilter.add(new Option(v, v))
      );
    } else if (name === '异常检测') {
      this.kindFilter.add(new Option('全部类别', '全部类别'));
    } else {
      this.kindFilter.classList.add('hidden');
    }
    this.kindFilter.addEventListener('change', () => this.applyFilter());
    toolbar.appendChild(this.kindFilter);

    this.countLabel = document.createElement('span');
    this.countLabel.className = 'muted';
    this.countLabel.textContent = '0 条';
    toolbar.appendChild(this.countLabel);

    this.updatePager = addResultPager(toolbar, this);

    this.copyBtn = document.createElement('button');
    this.copyBtn.className = 'btn-secondary btn-sm';
    this.copyBtn.textContent = '复制整条记录';
    this.copyBtn.disabled = true;
    if (!['进路分析', '要素映射', '异常检测'].includes(name)) {
      this.copyBtn.classList.add('hidden');
    }
    this.copyBtn.onclick = () => this.copyCurrentRow();
    toolbar.appendChild(this.copyBtn);

    this.el.appendChild(toolbar);

    const split = document.createElement('div');
    split.className = 'table-split';

    this.tableWrap = document.createElement('div');
    this.tableWrap.className = 'table-wrap';
    this.table = document.createElement('table');
    this.table.className = 'data-table';
    this.thead = document.createElement('thead');
    this.tbody = document.createElement('tbody');
    this.table.append(this.thead, this.tbody);
    this.tableWrap.appendChild(this.table);

    const vHandle = document.createElement('div');
    vHandle.className = 'v-splitter-handle';

    this.detail = document.createElement('div');
    this.detail.className =
      'text-browser' + (['要素映射', '异常检测'].includes(name) ? ' tall' : '');
    this.detail.dataset.placeholder = '选择一行查看完整内容';

    // Vertical resize drag between table and detail pane
    vHandle.addEventListener('mousedown', (e) => {
      e.preventDefault();
      const startY = e.clientY;
      const startH = this.detail.getBoundingClientRect().height;
      const onMove = (ev) => {
        const nextH = Math.max(70, Math.min(360, startH - (ev.clientY - startY)));
        this.detail.style.height = `${nextH}px`;
      };
      const onUp = () => {
        window.removeEventListener('mousemove', onMove);
        window.removeEventListener('mouseup', onUp);
      };
      window.addEventListener('mousemove', onMove);
      window.addEventListener('mouseup', onUp);
    });

    split.append(this.tableWrap, vHandle, this.detail);
    this.el.appendChild(split);
  }

  deferCsv(path) {
    this.pendingPath = path;
    this.currentLoad = null;
    this.loadVersion++;
    this.rows = [];
    this.headers = [];
    this.tableHeaders = [];
    this.filtered = [];
    this.page = 0;
    this.selectedRowIndex = -1;
    this.thead.innerHTML = '';
    this.tbody.innerHTML = '';
    this.detail.innerHTML = '';
    this.updatePager(0, 0);
    this.countLabel.textContent = '等待打开此页后加载';
    this.copyBtn.disabled = true;
  }

  loadPendingCsv() {
    if (this.pendingPath) {
      this.currentLoad = this.loadCsv(this.pendingPath);
    }
    return this.currentLoad;
  }

  async loadCsv(path) {
    this.pendingPath = null;
    const version = ++this.loadVersion;
    this.countLabel.textContent = '正在加载…';
    try {
      const data = await invoke('load_csv_table', { path });
      if (version !== this.loadVersion) return;
      this.headers = data.headers || [];
      this.rows = data.rows || [];
    } catch {
      if (version === this.loadVersion) this.countLabel.textContent = '读取结果失败';
      return;
    }
    if (this.name === '异常检测') {
      this.kindFilter.innerHTML = '';
      this.kindFilter.add(new Option('全部类别', '全部类别'));
      const cats = [...new Set(this.rows.map((r) => r.category).filter(Boolean))].sort();
      cats.forEach((c) => this.kindFilter.add(new Option(c, c)));
    }
    this.sortCol = -1;
    this.applyFilter();
  }

  applyFilter() {
    const query = this.searchInput.value.trim().toLowerCase();
    const kind = this.kindFilter.value;
    const selected = [];
    for (let i = 0; i < this.rows.length; i++) {
      const row = this.rows[i];
      if (query) {
        const joined = Object.values(row).join(' ').toLowerCase();
        if (!joined.includes(query)) continue;
      }
      if (this.name === '进路分析' && kind !== '全部判定' && row.route_kind !== kind) {
        continue;
      }
      if (this.name === '要素映射' && kind !== '全部状态') {
        const st = row.mapping_status || row.status || '';
        if (kind === '需核对') {
          if (['一致', '物理引用覆盖（有补充）', '未核验'].includes(st)) continue;
        } else if (st !== kind) {
          continue;
        }
      }
      if (this.name === '异常检测' && kind !== '全部类别' && row.category !== kind) {
        continue;
      }
      selected.push(i);
    }

    if (this.name === '进路分析') {
      const pick = ROUTE_TABLE_FIELDS.filter((f) => this.headers.includes(f));
      this.tableHeaders = pick.length ? pick : [...this.headers];
    } else if (this.name === '要素映射') {
      const wanted = [
        'element_type',
        'element_name',
        'mapping_status',
        'primary_count',
        'primary_digit_names',
        'primary_bit_positions',
        'mapping_note',
      ];
      const pick = wanted.filter((f) => this.headers.includes(f));
      this.tableHeaders = pick.length ? pick : [...this.headers];
    } else if (this.name === '异常检测') {
      const hiddenCols = new Set(['object_code', 'element_type', 'station_code']);
      this.tableHeaders = this.headers.filter(
        (f) => !hiddenCols.has(f) && this.rows.some((r) => r[f])
      );
      if (!this.tableHeaders.length) this.tableHeaders = [...this.headers];
    } else {
      this.tableHeaders = [...this.headers];
    }

    if (this.sortCol >= 0 && this.sortCol < this.tableHeaders.length) {
      const field = this.tableHeaders[this.sortCol];
      const dir = this.sortAsc ? 1 : -1;
      selected.sort((a, b) => {
        const va = this.rows[a][field] || '';
        const vb = this.rows[b][field] || '';
        const na = Number(va);
        const nb = Number(vb);
        if (va !== '' && vb !== '' && !Number.isNaN(na) && !Number.isNaN(nb)) {
          return (na - nb) * dir;
        }
        return va.localeCompare(vb, 'zh-CN') * dir;
      });
    }

    this.filtered = selected;
    this.page = 0;
    this.selectedRowIndex = -1;
    this.detail.innerHTML = '';
    this.copyBtn.disabled = true;

    const prevLeft = this.tableWrap.scrollLeft;
    this.renderHeader();
    this.renderPage(0);
    this.tableWrap.scrollLeft = prevLeft;
  }

  renderHeader() {
    const titles = { ...FIELD_TITLES };
    if (this.name === '信号事件') {
      titles.old_value = '转换前值';
      titles.new_value = '转换后值';
      titles.old_state = '转换前状态';
      titles.new_state = '转换后状态';
    }
    const tr = document.createElement('tr');
    this.tableHeaders.forEach((field, colIdx) => {
      const th = document.createElement('th');
      const arrow = this.sortCol === colIdx ? (this.sortAsc ? ' ▲' : ' ▼') : '';
      th.textContent = (titles[field] || field) + arrow;
      th.onclick = () => {
        if (this.sortCol === colIdx) {
          this.sortAsc = !this.sortAsc;
        } else {
          this.sortCol = colIdx;
          this.sortAsc = true;
        }
        this.applyFilter();
      };
      tr.appendChild(th);
    });
    this.thead.innerHTML = '';
    this.thead.appendChild(tr);
  }

  renderPage(page) {
    this.page = page;
    const start = page * RESULT_PAGE_SIZE;
    const end = Math.min(start + RESULT_PAGE_SIZE, this.filtered.length);
    const frag = document.createDocumentFragment();
    const fallbacks = {
      complete_signal_chain: 'signal_chain',
      complete_route_full_open_time: 'route_full_open_time',
      complete_end_signals: 'end_signals',
    };
    const typeMap = { signal: '信号机', switch: '道岔', track: '轨道区段' };
    const sevMap = { warning: '警告', info: '提示', error: '错误' };

    for (let pos = start; pos < end; pos++) {
      const srcIdx = this.filtered[pos];
      const row = this.rows[srcIdx];
      const tr = document.createElement('tr');
      if (srcIdx === this.selectedRowIndex) tr.classList.add('selected');

      for (const field of this.tableHeaders) {
        const td = document.createElement('td');
        let val = row[field] || '';
        if (!val && fallbacks[field]) val = row[fallbacks[field]] || '';
        let display = val;
        if (field === 'detail' || field === 'mapping_note' || field === 'message') {
          display = val.split('\n')[0] || '';
          td.title = val;
        } else if (field === 'element_type' || field === 'map_type') {
          display = typeMap[val] || val;
        } else if (field === 'severity') {
          display = sevMap[val] || val;
        } else if (
          [
            'complete_signal_chain',
            'signal_chain',
            'track_circuits',
            'complete_track_circuits',
            'occupied_sequence',
          ].includes(field)
        ) {
          td.title = val;
        }

        if (field === 'confidence') {
          if (val === '高') td.className = 'badge-high';
          else if (val === '中') td.className = 'badge-mid';
          else if (val === '低') td.className = 'badge-low';
        } else if (field === 'route_kind') {
          if (val === '实际走行进路') td.className = 'badge-high';
          else if (val === '候选进路') td.className = 'badge-mid';
          else if (val === '未解析') td.className = 'badge-low';
        } else if (field === 'mapping_status' || field === 'status') {
          if (val === '一致') td.className = 'badge-high';
          else if (val === '物理引用覆盖（有补充）') td.className = 'badge-info';
          else if (val === '未核验') td.className = 'badge-muted';
          else td.className = 'badge-mid';
        }

        const isDeviceLink =
          val &&
          ((this.name === '异常检测' && (field === 'object_name' || field === 'device')) ||
            (this.name === '要素映射' && (field === 'element_name' || field === 'map_name')));

        if (isDeviceLink) {
          const span = document.createElement('span');
          span.className = 'cell-link';
          span.textContent = display;
          span.title = '点击后在站场平面图中定位此设备';
          span.onclick = (e) => {
            e.stopPropagation();
            this.selectRow(tr, srcIdx);
            this.callbacks.onDeviceActivated?.(row);
          };
          td.appendChild(span);
        } else {
          td.textContent = display;
        }
        tr.appendChild(td);
      }

      tr.onclick = () => this.selectRow(tr, srcIdx);
      tr.ondblclick = () => {
        this.selectRow(tr, srcIdx);
        this.callbacks.onRowActivated?.(row);
      };
      frag.appendChild(tr);
    }

    this.tbody.replaceChildren(frag);
    this.tableWrap.scrollTop = 0;
    this.updatePager(page, this.filtered.length);
  }

  selectRow(tr, srcIdx) {
    this.tbody.querySelector('tr.selected')?.classList.remove('selected');
    tr.classList.add('selected');
    this.selectedRowIndex = srcIdx;
    const row = this.rows[srcIdx];
    this.copyBtn.disabled = !row;
    if (!row) {
      this.detail.innerHTML = '';
      return;
    }
    this.callbacks.onRowSelected?.(row);
    let detailFields = [...this.headers];
    if (this.name === '要素映射' || this.name === '异常检测') {
      const first =
        this.name === '要素映射'
          ? [
              'mapping_status',
              'mapping_note',
              'condll_references',
              'primary_digit_names',
              'primary_bit_positions',
              'primary_digit_addresses',
            ]
          : ['detail', 'message', 'category', 'object_name', 'device', 'point'];
      detailFields = [
        ...first.filter((f) => this.headers.includes(f)),
        ...this.headers.filter((f) => !first.includes(f)),
      ];
    }
    const htmlRows = [];
    for (const field of detailFields) {
      const v = row[field];
      if (v) {
        htmlRows.push(
          `<tr><td class="k">${escapeHtml(FIELD_TITLES[field] || field)}</td>` +
            `<td>${escapeHtml(v).replace(/\n/g, '<br>')}</td></tr>`
        );
      }
    }
    const { scrollTop, scrollLeft } = this.detail;
    this.detail.innerHTML = `<table class="detail-table">${htmlRows.join('')}</table>`;
    this.detail.scrollTop = scrollTop;
    this.detail.scrollLeft = scrollLeft;
  }

  copyCurrentRow() {
    if (this.selectedRowIndex < 0 || !this.rows[this.selectedRowIndex]) return;
    const text = JSON.stringify(this.rows[this.selectedRowIndex], null, 2);
    navigator.clipboard?.writeText(text).catch(() => {});
    this.copyBtn.textContent = '已复制';
    setTimeout(() => {
      this.copyBtn.textContent = '复制整条记录';
    }, 1500);
  }

  async selectRouteById(routeId) {
    const load = this.loadPendingCsv();
    const version = this.loadVersion;
    await load;
    if (this.loadVersion !== version) return false;
    this.searchInput.value = '';
    if (this.name === '进路分析') this.kindFilter.selectedIndex = 0;
    this.applyFilter();
    const pos = this.filtered.findIndex((idx) => this.rows[idx].route_id === routeId);
    if (pos < 0) return false;
    this.renderPage(Math.floor(pos / RESULT_PAGE_SIZE));
    const tr = this.tbody.children[pos % RESULT_PAGE_SIZE];
    if (!tr) return false;
    this.selectRow(tr, this.filtered[pos]);
    tr.scrollIntoView({ block: 'center' });
    return true;
  }
}

export class ElementSearchWidget {
  constructor(container, onRouteActivated) {
    this.onRouteActivated = onRouteActivated;
    this.rows = [];
    this.filtered = [];
    this.page = 0;
    this.pendingPath = null;
    this.loadVersion = 0;
    this.headers = [
      'route_id',
      'open_time',
      'element_type',
      'element_name',
      'element_code',
      'role',
      'required_state',
      'evidence_time',
      'route_kind',
      'confidence',
    ];

    this.el = document.createElement('div');
    this.el.className = 'tab-pane hidden';
    container.appendChild(this.el);

    const toolbar = document.createElement('div');
    toolbar.className = 'table-toolbar';

    this.typeFilter = document.createElement('select');
    this.typeFilter.className = 'control-select';
    ['全部类型', '信号机', '道岔', '轨道电路', '绝缘节'].forEach((v) =>
      this.typeFilter.add(new Option(v, v))
    );

    this.roleFilter = document.createElement('select');
    this.roleFilter.className = 'control-select';
    ['全部角色', '始端信号', '终端信号', '进路路径', '道岔条件', '占用证据'].forEach((v) =>
      this.roleFilter.add(new Option(v, v))
    );

    const kwWrap = document.createElement('div');
    kwWrap.className = 'clearable-input search-wrap';
    this.keyword = document.createElement('input');
    this.keyword.type = 'text';
    this.keyword.placeholder = '输入要素名称或唯一编码，如 D20、12DG、0923483080300036…';
    const clearBtn = document.createElement('button');
    clearBtn.className = 'clear-btn';
    clearBtn.textContent = '×';
    clearBtn.onclick = () => {
      this.keyword.value = '';
      clearBtn.classList.remove('has-value');
      this.applyFilter();
    };
    this.keyword.addEventListener('input', () => {
      clearBtn.classList.toggle('has-value', !!this.keyword.value);
      this.applyFilter();
    });
    kwWrap.append(this.keyword, clearBtn);

    this.countLabel = document.createElement('span');
    this.countLabel.className = 'muted';
    this.countLabel.textContent = '0 条';

    this.typeFilter.addEventListener('change', () => this.applyFilter());
    this.roleFilter.addEventListener('change', () => this.applyFilter());
    toolbar.append(this.typeFilter, this.roleFilter, kwWrap, this.countLabel);
    this.updatePager = addResultPager(toolbar, this);
    this.el.appendChild(toolbar);

    const tip = document.createElement('div');
    tip.className = 'muted';
    tip.textContent = '双击记录可跳转到对应进路并在平面图上定位。相同要素可按不同角色多次出现。';
    this.el.appendChild(tip);

    this.tableWrap = document.createElement('div');
    this.tableWrap.className = 'table-wrap';
    this.table = document.createElement('table');
    this.table.className = 'data-table';
    this.thead = document.createElement('thead');
    this.tbody = document.createElement('tbody');
    this.table.append(this.thead, this.tbody);
    this.tableWrap.appendChild(this.table);
    this.el.appendChild(this.tableWrap);
  }

  deferCsv(path) {
    this.pendingPath = path;
    this.loadVersion++;
    this.rows = [];
    this.filtered = [];
    this.page = 0;
    this.tbody.innerHTML = '';
    this.updatePager(0, 0);
    this.countLabel.textContent = '等待打开此页后加载';
  }

  async loadPendingCsv() {
    if (this.pendingPath) {
      const p = this.pendingPath;
      this.pendingPath = null;
      await this.loadCsv(p);
    }
  }

  async loadCsv(path) {
    this.pendingPath = null;
    const version = ++this.loadVersion;
    this.countLabel.textContent = '正在加载…';
    try {
      const data = await invoke('load_csv_table', { path });
      if (version !== this.loadVersion) return;
      this.rows = data.rows || [];
    } catch {
      if (version === this.loadVersion) this.countLabel.textContent = '读取结果失败';
      return;
    }
    this.applyFilter();
  }

  applyFilter() {
    const q = this.keyword.value.trim().toLowerCase();
    const ftype = this.typeFilter.value;
    const role = this.roleFilter.value;
    this.filtered = [];
    for (let i = 0; i < this.rows.length; i++) {
      const r = this.rows[i];
      if (ftype !== '全部类型' && r.element_type !== ftype) continue;
      if (role !== '全部角色' && r.role !== role) continue;
      if (q && !`${r.element_name || ''} ${r.element_code || ''}`.toLowerCase().includes(q)) {
        continue;
      }
      this.filtered.push(i);
    }
    const prevLeft = this.tableWrap.scrollLeft;
    this.thead.innerHTML = `<tr>${this.headers
      .map((h) => `<th>${escapeHtml(FIELD_TITLES[h] || h)}</th>`)
      .join('')}</tr>`;
    this.renderPage(0);
    this.tableWrap.scrollLeft = prevLeft;
  }

  renderPage(page) {
    this.page = page;
    const start = page * RESULT_PAGE_SIZE;
    const end = Math.min(start + RESULT_PAGE_SIZE, this.filtered.length);
    const frag = document.createDocumentFragment();
    for (let pos = start; pos < end; pos++) {
      const row = this.rows[this.filtered[pos]];
      const tr = document.createElement('tr');
      for (const field of this.headers) {
        const td = document.createElement('td');
        const val = row[field] || '';
        td.textContent = val;
        if (field === 'role' && val === '占用证据') td.className = 'badge-high';
        tr.appendChild(td);
      }
      tr.onclick = () => {
        this.tbody.querySelector('tr.selected')?.classList.remove('selected');
        tr.classList.add('selected');
      };
      tr.ondblclick = () => {
        if (row.route_id) this.onRouteActivated?.(row.route_id);
      };
      frag.appendChild(tr);
    }
    this.tbody.replaceChildren(frag);
    this.tableWrap.scrollTop = 0;
    this.updatePager(page, this.filtered.length);
  }
}

export class FullSignalTableWidget {
  constructor(container) {
    this.pendingPath = null;
    this.loaded = false;
    this.headers = [];
    this.page = 0;
    this.pages = 1;
    this.columnPage = 0;
    this.requestVersion = 0;
    this.filterRows = [];
    this.searchTimer = null;

    this.el = document.createElement('div');
    this.el.className = 'tab-pane hidden';
    container.appendChild(this.el);

    const controls = document.createElement('div');
    controls.className = 'table-toolbar';
    this.openBtn = document.createElement('button');
    this.openBtn.className = 'btn-secondary btn-sm';
    this.openBtn.textContent = '打开 CSV';
    this.openBtn.onclick = async () => {
      const picked = await invoke('pick_path', { mode: 'csv', current: '' });
      if (picked) this.loadCsv(picked);
    };

    this.searchInput = document.createElement('input');
    this.searchInput.type = 'text';
    this.searchInput.className = 'search-wrap';
    this.searchInput.placeholder = '搜索前六列 Digit 配置（不区分大小写）';

    this.modeSelect = document.createElement('select');
    this.modeSelect.className = 'control-select';
    this.modeSelect.add(new Option('模糊匹配（包含）', 'fuzzy'));
    this.modeSelect.add(new Option('完全匹配（整格）', 'exact'));

    controls.append(this.openBtn, this.searchInput, this.modeSelect);
    this.el.appendChild(controls);

    const filterControls = document.createElement('div');
    filterControls.className = 'table-toolbar';
    this.addFilterBtn = document.createElement('button');
    this.addFilterBtn.className = 'btn-secondary btn-sm';
    this.addFilterBtn.textContent = '添加筛选';
    this.addFilterBtn.onclick = () => this.addFilter();

    this.clearFiltersBtn = document.createElement('button');
    this.clearFiltersBtn.className = 'btn-secondary btn-sm';
    this.clearFiltersBtn.textContent = '清空筛选';
    this.clearFiltersBtn.onclick = () => this.clearFilters();

    const filterTip = document.createElement('span');
    filterTip.className = 'muted';
    filterTip.textContent = '条件之间同时满足；每条可填多个值，用 | 分隔，任一值匹配即可。';
    filterControls.append(this.addFilterBtn, this.clearFiltersBtn, filterTip);
    this.el.appendChild(filterControls);

    this.filterContainer = document.createElement('div');
    this.filterContainer.className = 'full-signal-filters';
    this.el.appendChild(this.filterContainer);

    const scopeTip = document.createElement('div');
    scopeTip.className = 'muted';
    scopeTip.textContent =
      '搜索范围：前六列信号配置；JSON 来源缺失的配置字段留空。时间列显示原始 0/1。按住 Shift 滚动鼠标滚轮可左右移动时间列；前六列固定。';
    this.el.appendChild(scopeTip);

    this.columnControls = document.createElement('div');
    this.columnControls.className = 'table-toolbar hidden';
    this.prevColumnBtn = document.createElement('button');
    this.nextColumnBtn = document.createElement('button');
    this.prevColumnBtn.className = this.nextColumnBtn.className = 'btn-secondary btn-sm';
    this.prevColumnBtn.textContent = '上一组时间列';
    this.nextColumnBtn.textContent = '下一组时间列';
    this.prevColumnBtn.onclick = () => this.runQuery(this.page, this.columnPage - 1);
    this.nextColumnBtn.onclick = () => this.runQuery(this.page, this.columnPage + 1);
    this.columnSelect = document.createElement('select');
    this.columnSelect.className = 'control-select';
    this.columnSelect.setAttribute('aria-label', '跳转到一组时间列');
    this.columnSelect.onchange = () => this.runQuery(this.page, Number(this.columnSelect.value));
    this.columnControls.append(this.prevColumnBtn, this.columnSelect, this.nextColumnBtn);
    this.el.appendChild(this.columnControls);

    this.tableWrap = document.createElement('div');
    this.tableWrap.className = 'frozen-table-wrap';
    this.tableWrap.addEventListener(
      'wheel',
      (e) => {
        if (e.shiftKey) {
          this.tableWrap.scrollLeft += e.deltaY || e.deltaX;
          e.preventDefault();
        }
      },
      { passive: false }
    );
    this.table = document.createElement('table');
    this.table.className = 'frozen-table';
    this.thead = document.createElement('thead');
    this.tbody = document.createElement('tbody');
    this.table.append(this.thead, this.tbody);
    this.tableWrap.appendChild(this.table);
    this.el.appendChild(this.tableWrap);

    const footer = document.createElement('div');
    footer.className = 'pager-footer';
    this.prevBtn = document.createElement('button');
    this.prevBtn.className = 'btn-secondary btn-sm';
    this.prevBtn.textContent = '上一页';
    this.prevBtn.disabled = true;
    this.prevBtn.onclick = () => this.runQuery(this.page - 1);

    this.nextBtn = document.createElement('button');
    this.nextBtn.className = 'btn-secondary btn-sm';
    this.nextBtn.textContent = '下一页';
    this.nextBtn.disabled = true;
    this.nextBtn.onclick = () => this.runQuery(this.page + 1);

    this.statusLabel = document.createElement('span');
    this.statusLabel.className = 'muted';
    this.statusLabel.textContent = '尚未加载全量信号结果';
    footer.append(this.prevBtn, this.nextBtn, this.statusLabel);
    this.el.appendChild(footer);

    this.searchInput.addEventListener('input', () => this.scheduleSearch());
    this.modeSelect.addEventListener('change', () => this.scheduleSearch());
  }

  deferCsv(path) {
    this.loaded = false;
    this.requestVersion++;
    this.clearFilters();
    this.headers = [];
    this.columnSelect.replaceChildren();
    this.pendingPath = path;
    this.thead.innerHTML = '';
    this.tbody.innerHTML = '';
    this.prevBtn.disabled = true;
    this.nextBtn.disabled = true;
    this.columnControls.classList.add('hidden');
    this.statusLabel.textContent = '切换至本页后加载全量信号结果';
  }

  async loadPendingCsv() {
    if (this.pendingPath) {
      const p = this.pendingPath;
      this.pendingPath = null;
      await this.loadCsv(p);
    }
  }

  async loadCsv(path) {
    this.pendingPath = null;
    clearTimeout(this.searchTimer);
    this.loaded = false;
    this.columnControls.classList.add('hidden');
    const version = ++this.requestVersion;
    this.statusLabel.textContent = '正在后台加载 CSV…';
    try {
      const data = await invoke('full_signal_load', { path });
      if (version !== this.requestVersion) return;
      this.loaded = true;
      this.headers = data.headers || [];
      this.refreshFilterHeaders();
      this.columnSelect.replaceChildren();
      for (let i = 0; i < data.column_pages && data.column_pages > 1; i++) {
        const start = 6 + i * data.column_page_size;
        const end = Math.min(start + data.column_page_size, this.headers.length) - 1;
        const range = start === end ? this.headers[start] : `${this.headers[start]} – ${this.headers[end]}`;
        this.columnSelect.add(new Option(`${i + 1}/${data.column_pages} · ${range}`, String(i)));
      }
      this.renderPage(data, false);
    } catch (err) {
      if (version !== this.requestVersion) return;
      this.loaded = false;
      this.thead.innerHTML = '';
      this.tbody.innerHTML = '';
      this.statusLabel.textContent =
        '尚未生成全量信号结果文件，请重新运行分析，或点击“打开 CSV”选择已有结果。';
      if (!String(err).startsWith('文件不存在')) {
        this.statusLabel.textContent = '加载失败：' + err;
      }
    }
  }

  addFilter() {
    const rowEl = document.createElement('div');
    rowEl.className = 'filter-row';
    const colSel = document.createElement('select');
    colSel.className = 'control-select';
    const opts = this.headers.length
      ? this.headers
      : ['index', 'name', 'ad', 'point_type', 'inverted', 'unit'];
    opts.forEach((h, i) => colSel.add(new Option(h, String(i))));
    if (opts.length > 1) colSel.selectedIndex = 1;

    const modeSel = document.createElement('select');
    modeSel.className = 'control-select';
    modeSel.add(new Option('完全匹配', 'exact'));
    modeSel.add(new Option('模糊匹配', 'fuzzy'));

    const valInput = document.createElement('input');
    valInput.type = 'text';
    valInput.placeholder = '多个值示例：D1-A | D1-B；筛选时间列可填 0 或 1';

    const delBtn = document.createElement('button');
    delBtn.className = 'btn-secondary btn-sm';
    delBtn.textContent = '删除';

    const entry = { rowEl, colSel, modeSel, valInput };
    this.filterRows.push(entry);
    delBtn.onclick = () => {
      this.filterRows = this.filterRows.filter((e) => e !== entry);
      rowEl.remove();
      this.scheduleSearch();
    };
    colSel.addEventListener('change', () => this.scheduleSearch());
    modeSel.addEventListener('change', () => this.scheduleSearch());
    valInput.addEventListener('input', () => this.scheduleSearch());

    rowEl.append(colSel, modeSel, valInput, delBtn);
    this.filterContainer.appendChild(rowEl);
  }

  clearFilters() {
    this.filterRows.forEach((e) => e.rowEl.remove());
    this.filterRows = [];
    this.scheduleSearch();
  }

  refreshFilterHeaders() {
    for (const entry of this.filterRows) {
      const prev = entry.colSel.selectedIndex;
      entry.colSel.innerHTML = '';
      this.headers.forEach((h, i) => entry.colSel.add(new Option(h, String(i))));
      entry.colSel.selectedIndex = Math.min(prev, Math.max(0, this.headers.length - 1));
    }
  }

  scheduleSearch() {
    clearTimeout(this.searchTimer);
    if (!this.loaded) return;
    this.requestVersion++;
    this.searchTimer = setTimeout(() => this.runQuery(0), 220);
  }

  async runQuery(page, columnPage = this.columnPage) {
    if (!this.loaded) return;
    clearTimeout(this.searchTimer);
    const version = ++this.requestVersion;
    const filters = this.filterRows
      .map((e) => ({
        column: Number(e.colSel.value) || 0,
        exact: e.modeSel.value === 'exact',
        values: e.valInput.value
          .split('|')
          .map((v) => v.trim())
          .filter(Boolean),
      }))
      .filter((f) => f.values.length > 0);
    this.statusLabel.textContent = '正在后台搜索…';
    try {
      const data = await invoke('full_signal_query', {
        query: this.searchInput.value.trim(),
        exact: this.modeSelect.value === 'exact',
        filters,
        page: Math.max(0, page),
        columnPage: Math.max(0, columnPage),
      });
      if (version !== this.requestVersion) return;
      this.renderPage(data);
    } catch (err) {
      if (version !== this.requestVersion) return;
      this.statusLabel.textContent = '搜索失败：' + err;
    }
  }

  renderPage(data, preserveColumns = true) {
    const previousLeft = preserveColumns && data.column_page === this.columnPage ? this.tableWrap.scrollLeft : 0;
    this.page = data.page;
    this.pages = data.pages;
    this.columnPage = data.column_page;
    const headers = data.visible_headers;
    const widths = [46, 62, 160, 66, 78, 68, 60]; // row# + first 6 frozen cols
    const lefts = [];
    let acc = 0;
    for (let i = 0; i < widths.length; i++) {
      lefts.push(acc);
      acc += widths[i];
    }

    const headCells = [`<th class="frozen-col" style="left:0;min-width:${widths[0]}px">#</th>`];
    headers.forEach((h, i) => {
      if (i < 6) {
        const cls = i === 5 ? 'frozen-col frozen-last' : 'frozen-col';
        headCells.push(
          `<th class="${cls}" style="left:${lefts[i + 1]}px;min-width:${widths[i + 1]}px">${escapeHtml(h)}</th>`
        );
      } else {
        headCells.push(`<th style="min-width:165px">${escapeHtml(h)}</th>`);
      }
    });
    this.thead.innerHTML = `<tr>${headCells.join('')}</tr>`;

    const bodyRows = [];
    for (const row of data.rows) {
      const tds = [`<td class="frozen-col" style="left:0">${row.row_number}</td>`];
      for (let i = 0; i < headers.length; i++) {
        const val = row.cells[i] ?? '';
        if (i < 6) {
          const cls = i === 5 ? 'frozen-col frozen-last' : 'frozen-col';
          tds.push(`<td class="${cls}" style="left:${lefts[i + 1]}px">${escapeHtml(val)}</td>`);
        } else {
          tds.push(`<td>${escapeHtml(val)}</td>`);
        }
      }
      bodyRows.push(`<tr>${tds.join('')}</tr>`);
    }
    this.tbody.innerHTML = bodyRows.join('');
    this.tableWrap.scrollTop = 0;
    this.tableWrap.scrollLeft = previousLeft;

    this.prevBtn.disabled = this.page <= 0;
    this.nextBtn.disabled = this.page + 1 >= this.pages;
    this.columnControls.classList.toggle('hidden', data.column_pages <= 1);
    this.columnSelect.value = String(this.columnPage);
    this.prevColumnBtn.disabled = this.columnPage <= 0;
    this.nextColumnBtn.disabled = this.columnPage + 1 >= data.column_pages;
    const fullPackCount = Math.max(0, data.headers.length - 6);
    this.statusLabel.textContent = `全量包 ${fullPackCount} 个 · 匹配 ${data.matched_rows.toLocaleString()} / 全部 ${data.total_rows.toLocaleString()} 行 · 第 ${this.page + 1}/${this.pages} 页 · 每页 ${data.page_size} 行 · 时间列第 ${this.columnPage + 1}/${data.column_pages} 组`;
  }
}
