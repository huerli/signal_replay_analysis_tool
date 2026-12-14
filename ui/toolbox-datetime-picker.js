/* ============================================================================
 * tool_box 统一轻量日期/时间选择组件（shared/toolbox-datetime）
 * 自动接管页面中静态与动态插入的 <input type="date|time|datetime-local">，
 * 替换为轻量纯 DOM 24 小时制日历/时间弹窗，彻底消除 WebKitGTK 原生控件卡顿。
 * ============================================================================ */
(() => {
  if (typeof window === 'undefined' || typeof document === 'undefined') return;
  if (window.ToolboxDateTimePicker) return;

  const SUPPORTED = new Set(['date', 'time', 'datetime-local']);
  const WEEKDAYS = ['一', '二', '三', '四', '五', '六', '日'];
  const MONTHS = ['1月', '2月', '3月', '4月', '5月', '6月', '7月', '8月', '9月', '10月', '11月', '12月'];
  const nativeValueDesc = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');

  const pad2 = n => String(n).padStart(2, '0');
  const pad4 = n => String(n).padStart(4, '0');

  function daysInMonth(year, month) {
    return new Date(year, month, 0).getDate();
  }

  function isValidDate(year, month, day) {
    if (!Number.isInteger(year) || !Number.isInteger(month) || !Number.isInteger(day)) return false;
    if (year < 1900 || year > 2199 || month < 1 || month > 12 || day < 1) return false;
    return day <= daysInMonth(year, month);
  }

  function isValidTime(hour, minute, second) {
    return Number.isInteger(hour) && Number.isInteger(minute) && Number.isInteger(second)
      && hour >= 0 && hour <= 23 && minute >= 0 && minute <= 59 && second >= 0 && second <= 59;
  }

  function parseDatePart(raw) {
    const text = String(raw || '').trim();
    if (!text) return null;
    let m = text.match(/^(\d{4})[-/.](\d{1,2})[-/.](\d{1,2})$/);
    if (!m) m = text.match(/^(\d{4})(\d{2})(\d{2})$/);
    if (!m) return null;
    const year = Number(m[1]);
    const month = Number(m[2]);
    const day = Number(m[3]);
    return isValidDate(year, month, day) ? { year, month, day } : null;
  }

  function parseTimePart(raw) {
    const text = String(raw || '').trim();
    if (!text) return null;
    const ampm = text.match(/^(\d{1,2}):(\d{1,2})(?::(\d{1,2}))?\s*(AM|PM)$/i);
    if (ampm) {
      let hour = Number(ampm[1]);
      const minute = Number(ampm[2]);
      const second = ampm[3] !== undefined ? Number(ampm[3]) : 0;
      const isPm = ampm[4].toUpperCase() === 'PM';
      if (hour < 1 || hour > 12) return null;
      if (hour === 12) hour = isPm ? 12 : 0;
      else if (isPm) hour += 12;
      return isValidTime(hour, minute, second) ? { hour, minute, second } : null;
    }
    let m = text.match(/^(\d{1,2}):(\d{1,2})(?::(\d{1,2}))?$/);
    if (!m) m = text.match(/^(\d{2})(\d{2})(\d{2})?$/);
    if (!m) return null;
    const hour = Number(m[1]);
    const minute = Number(m[2]);
    const second = m[3] !== undefined ? Number(m[3]) : 0;
    return isValidTime(hour, minute, second) ? { hour, minute, second } : null;
  }

  function parseValue(kind, raw) {
    const text = String(raw || '').trim();
    if (!text) return null;
    if (kind === 'date') {
      const d = parseDatePart(text.split(/[T\s]/)[0]);
      return d ? { ...d, hour: 0, minute: 0, second: 0 } : null;
    }
    if (kind === 'time') {
      const t = parseTimePart(text);
      return t ? { year: 1970, month: 1, day: 1, ...t } : null;
    }
    const dt = text.match(/^(\d{4}[-/.]\d{1,2}[-/.]\d{1,2}|\d{8})(?:[T\s]+(.+))?$/);
    if (!dt) return null;
    const d = parseDatePart(dt[1]);
    if (!d) return null;
    if (!dt[2]) return { ...d, hour: 0, minute: 0, second: 0 };
    const t = parseTimePart(dt[2]);
    if (!t) return null;
    return { ...d, ...t };
  }

  function formatValue(kind, parts, hasSeconds = false, sep = ' ') {
    if (!parts) return '';
    if (kind === 'date') {
      return `${pad4(parts.year)}-${pad2(parts.month)}-${pad2(parts.day)}`;
    }
    const timeStr = hasSeconds
      ? `${pad2(parts.hour)}:${pad2(parts.minute)}:${pad2(parts.second)}`
      : `${pad2(parts.hour)}:${pad2(parts.minute)}`;
    if (kind === 'time') return timeStr;
    return `${pad4(parts.year)}-${pad2(parts.month)}-${pad2(parts.day)}${sep}${timeStr}`;
  }

  function parseTimestamp(kind, raw) {
    const p = parseValue(kind, raw);
    if (!p) return NaN;
    if (kind === 'date') return Date.UTC(p.year, p.month - 1, p.day);
    if (kind === 'time') return ((p.hour * 3600) + (p.minute * 60) + p.second) * 1000;
    return new Date(p.year, p.month - 1, p.day, p.hour, p.minute, p.second).getTime();
  }

  function nowParts() {
    const d = new Date();
    return {
      year: d.getFullYear(),
      month: d.getMonth() + 1,
      day: d.getDate(),
      hour: d.getHours(),
      minute: d.getMinutes(),
      second: d.getSeconds(),
    };
  }

  function getMeta(input) {
    const kind = input.dataset.tbdKind || 'date';
    const hasSeconds = input.dataset.tbdSeconds === '1';
    const sep = input.dataset.tbdSep || ' ';
    return { kind, hasSeconds, sep };
  }

  function setInputValue(input, nextVal, emit = true) {
    const prev = input.value;
    if (nativeValueDesc && typeof nativeValueDesc.set === 'function') {
      nativeValueDesc.set.call(input, nextVal);
    } else {
      input.value = nextVal;
    }
    if (emit && prev !== nextVal) {
      input.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
      input.dispatchEvent(new Event('change', { bubbles: true }));
    }
  }

  let active = null; // { input, anchor, popup, dialog, state, positionCleanup, ymMode }

  function closePopover(restoreFocus = false) {
    if (!active) return;
    const { input, popup, dialog, positionCleanup } = active;
    active = null;
    positionCleanup?.();
    dialog?.removeEventListener('close', onParentDialogClose);
    if (typeof popup.hidePopover === 'function' && popup.matches(':popover-open')) {
      try { popup.hidePopover(); } catch {}
    }
    popup.remove();
    input.setAttribute('aria-expanded', 'false');
    if (restoreFocus && input.isConnected) {
      input.focus({ preventScroll: true });
    }
  }

  function onParentDialogClose() {
    closePopover(false);
  }

  function positionPopover(anchor, popup) {
    const edge = 8;
    const gap = 4;
    const { clientWidth: vw, clientHeight: vh } = document.documentElement;
    const rect = anchor.getBoundingClientRect();
    if (!rect.width && !rect.height) {
      closePopover(false);
      return;
    }
    const popW = popup.offsetWidth || 260;
    const popH = popup.offsetHeight || 280;
    const below = vh - rect.bottom - edge - gap;
    const above = rect.top - edge - gap;
    const openAbove = below < popH && above > below;
    const top = openAbove
      ? Math.max(edge, rect.top - gap - popH)
      : Math.max(edge, Math.min(rect.bottom + gap, vh - edge - popH));
    const left = Math.max(edge, Math.min(rect.left, vw - edge - popW));
    popup.style.top = `${Math.round(top)}px`;
    popup.style.left = `${Math.round(left)}px`;
  }

  function scrollSelectedTimeCells(popup) {
    for (const col of popup.querySelectorAll('.tbd-time-col')) {
      const sel = col.querySelector('.tbd-time-cell.is-selected');
      if (!sel) continue;
      const target = sel.offsetTop - Math.max(0, (col.clientHeight - sel.offsetHeight) / 2);
      col.scrollTop = Math.max(0, target);
    }
  }

  function renderPopover() {
    if (!active) return;
    const { input, anchor, popup, state } = active;
    const { kind, hasSeconds, sep } = getMeta(input);
    const hasDate = kind === 'date' || kind === 'datetime-local';
    const hasTime = kind === 'time' || kind === 'datetime-local';
    const today = nowParts();

    const body = document.createElement('div');
    body.className = `tbd-body${hasDate && hasTime ? ' has-both' : ''}`;

    const commit = (nextParts, shouldClose = false) => {
      state.selected = nextParts ? { ...nextParts } : null;
      if (nextParts) {
        state.viewYear = nextParts.year;
        state.viewMonth = nextParts.month;
      }
      const formatted = nextParts ? formatValue(kind, nextParts, hasSeconds, sep) : '';
      setInputValue(input, formatted, true);
      if (shouldClose) {
        closePopover(true);
      } else {
        renderPopover();
      }
    };

    if (hasDate) {
      const cal = document.createElement('div');
      cal.className = 'tbd-cal';

      const head = document.createElement('div');
      head.className = 'tbd-cal-head';
      const mkNav = (text, title, stepMonths) => {
        const b = document.createElement('button');
        b.type = 'button';
        b.className = 'tbd-nav-btn';
        b.textContent = text;
        b.title = title;
        b.onclick = () => {
          const d = new Date(state.viewYear, state.viewMonth - 1 + stepMonths, 1);
          state.viewYear = Math.min(2199, Math.max(1900, d.getFullYear()));
          state.viewMonth = d.getMonth() + 1;
          renderPopover();
        };
        return b;
      };
      const ymBtn = document.createElement('button');
      ymBtn.type = 'button';
      ymBtn.className = 'tbd-ym-btn';
      ymBtn.textContent = `${state.viewYear}年 ${state.viewMonth}月`;
      ymBtn.title = active.ymMode ? '返回日历' : '快速切换年份和月份';
      ymBtn.onclick = () => {
        active.ymMode = !active.ymMode;
        renderPopover();
      };
      head.append(
        mkNav('«', '上一年', -12),
        mkNav('‹', '上一月', -1),
        ymBtn,
        mkNav('›', '下一月', 1),
        mkNav('»', '下一年', 12),
      );
      cal.append(head);

      if (active.ymMode) {
        const ymWrap = document.createElement('div');
        ymWrap.className = 'tbd-ym-picker';
        const yearRow = document.createElement('div');
        yearRow.className = 'tbd-year-row';
        const prevY = mkNav('‹', '上一年', -12);
        const nextY = mkNav('›', '下一年', 12);
        const yLabel = document.createElement('span');
        yLabel.className = 'tbd-year-label';
        yLabel.textContent = `${state.viewYear} 年`;
        yearRow.append(prevY, yLabel, nextY);

        const mGrid = document.createElement('div');
        mGrid.className = 'tbd-month-grid';
        MONTHS.forEach((label, idx) => {
          const mNum = idx + 1;
          const mb = document.createElement('button');
          mb.type = 'button';
          mb.className = `tbd-month-btn${mNum === state.viewMonth ? ' is-selected' : ''}`;
          mb.textContent = label;
          mb.onclick = () => {
            state.viewMonth = mNum;
            active.ymMode = false;
            renderPopover();
          };
          mGrid.append(mb);
        });
        ymWrap.append(yearRow, mGrid);
        cal.append(ymWrap);
      } else {
        const wRow = document.createElement('div');
        wRow.className = 'tbd-weekdays';
        for (const w of WEEKDAYS) {
          const s = document.createElement('span');
          s.textContent = w;
          wRow.append(s);
        }
        const grid = document.createElement('div');
        grid.className = 'tbd-days';

        const firstDow = (new Date(state.viewYear, state.viewMonth - 1, 1).getDay() + 6) % 7; // Monday=0
        const curDays = daysInMonth(state.viewYear, state.viewMonth);
        const prevDate = new Date(state.viewYear, state.viewMonth - 2, 1);
        const prevYear = prevDate.getFullYear();
        const prevMonth = prevDate.getMonth() + 1;
        const prevDays = daysInMonth(prevYear, prevMonth);
        const nextDate = new Date(state.viewYear, state.viewMonth, 1);
        const nextYear = nextDate.getFullYear();
        const nextMonth = nextDate.getMonth() + 1;

        for (let i = 0; i < 42; i++) {
          let y = state.viewYear;
          let m = state.viewMonth;
          let d;
          let outside = false;
          if (i < firstDow) {
            y = prevYear;
            m = prevMonth;
            d = prevDays - firstDow + i + 1;
            outside = true;
          } else if (i >= firstDow + curDays) {
            y = nextYear;
            m = nextMonth;
            d = i - firstDow - curDays + 1;
            outside = true;
          } else {
            d = i - firstDow + 1;
          }
          const btn = document.createElement('button');
          btn.type = 'button';
          btn.className = 'tbd-day';
          if (outside) btn.classList.add('is-outside');
          if (y === today.year && m === today.month && d === today.day) btn.classList.add('is-today');
          if (state.selected && y === state.selected.year && m === state.selected.month && d === state.selected.day) {
            btn.classList.add('is-selected');
          }
          btn.textContent = String(d);
          btn.onclick = () => {
            const base = state.selected || { hour: 0, minute: 0, second: 0 };
            commit({ year: y, month: m, day: d, hour: base.hour, minute: base.minute, second: base.second }, kind === 'date');
          };
          grid.append(btn);
        }
        cal.append(wRow, grid);
      }
      body.append(cal);
    }

    if (hasTime) {
      const timeWrap = document.createElement('div');
      timeWrap.className = 'tbd-time';
      timeWrap.dataset.cols = hasSeconds ? '3' : '2';

      const titleRow = document.createElement('div');
      titleRow.className = 'tbd-time-title';
      for (const lbl of (hasSeconds ? ['时', '分', '秒'] : ['时', '分'])) {
        const s = document.createElement('span');
        s.textContent = lbl;
        titleRow.append(s);
      }

      const cols = document.createElement('div');
      cols.className = 'tbd-time-cols';

      const cur = state.selected || {
        year: state.viewYear,
        month: state.viewMonth,
        day: Math.min(today.day, daysInMonth(state.viewYear, state.viewMonth)),
        hour: 0,
        minute: 0,
        second: 0,
      };

      const buildCol = (maxVal, field) => {
        const col = document.createElement('div');
        col.className = 'tbd-time-col';
        for (let v = 0; v <= maxVal; v++) {
          const cell = document.createElement('button');
          cell.type = 'button';
          cell.className = `tbd-time-cell${state.selected && cur[field] === v ? ' is-selected' : ''}`;
          cell.textContent = pad2(v);
          cell.onclick = () => {
            const base = state.selected || {
              year: today.year,
              month: today.month,
              day: today.day,
              hour: 0,
              minute: 0,
              second: 0,
            };
            const next = { ...base, [field]: v };
            if (!hasSeconds) next.second = 0;
            commit(next, false);
          };
          col.append(cell);
        }
        return col;
      };

      cols.append(buildCol(23, 'hour'), buildCol(59, 'minute'));
      if (hasSeconds) cols.append(buildCol(59, 'second'));
      timeWrap.append(titleRow, cols);
      body.append(timeWrap);
    }

    const foot = document.createElement('div');
    foot.className = 'tbd-foot';
    const leftGroup = document.createElement('div');
    leftGroup.className = 'tbd-foot-group';
    const rightGroup = document.createElement('div');
    rightGroup.className = 'tbd-foot-group';

    const mkFootBtn = (text, cls, onclick) => {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = `tbd-foot-btn${cls ? ` ${cls}` : ''}`;
      b.textContent = text;
      b.onclick = onclick;
      return b;
    };

    if (kind === 'date') {
      leftGroup.append(mkFootBtn('今天', '', () => commit(nowParts(), true)));
    } else if (kind === 'time') {
      leftGroup.append(
        mkFootBtn('此刻', '', () => {
          const n = nowParts();
          if (!hasSeconds) n.second = 0;
          commit(n, false);
        }),
        mkFootBtn(hasSeconds ? '00:00:00' : '00:00', '', () => {
          commit({ year: 1970, month: 1, day: 1, hour: 0, minute: 0, second: 0 }, false);
        }),
      );
    } else {
      leftGroup.append(
        mkFootBtn('此刻', '', () => {
          const n = nowParts();
          if (!hasSeconds) n.second = 0;
          commit(n, false);
        }),
        mkFootBtn('今日 00:00', '', () => {
          const n = nowParts();
          commit({ year: n.year, month: n.month, day: n.day, hour: 0, minute: 0, second: 0 }, false);
        }),
      );
    }

    if (!input.required) {
      rightGroup.append(mkFootBtn('清空', '', () => commit(null, true)));
    }
    if (hasTime) {
      rightGroup.append(mkFootBtn('确定', 'is-primary', () => {
        if (!state.selected && input.value.trim()) {
          const parsed = parseValue(kind, input.value);
          if (parsed) commit(parsed, true);
          else closePopover(true);
        } else {
          closePopover(true);
        }
      }));
    }

    foot.append(leftGroup, rightGroup);
    popup.replaceChildren(body, foot);
    positionPopover(anchor, popup);
    if (hasTime) scrollSelectedTimeCells(popup);
  }

  function openPopover(input, anchorEl) {
    if (!input || input.disabled || input.readOnly) return;
    if (active && active.input === input) {
      positionPopover(active.anchor, active.popup);
      return;
    }
    closePopover(false);
    const { kind } = getMeta(input);
    const parsed = parseValue(kind, input.value);
    const now = nowParts();
    const anchor = anchorEl || input;

    const popup = document.createElement('div');
    popup.className = 'tbd-popover';
    popup.setAttribute('role', 'dialog');
    popup.setAttribute('aria-label', kind === 'time' ? '选择时间' : kind === 'date' ? '选择日期' : '选择日期时间');
    popup.addEventListener('mousedown', e => {
      if (e.target.closest('button')) e.preventDefault();
    });

    const dialog = anchor.closest('dialog');
    (dialog || document.body).append(popup);
    if (typeof popup.showPopover === 'function') {
      popup.setAttribute('popover', 'manual');
      try { popup.showPopover(); } catch {}
    }

    const onReposition = () => {
      if (active?.popup === popup) positionPopover(anchor, popup);
    };
    const onScroll = e => {
      if (active?.popup === popup && !popup.contains(e.target)) positionPopover(anchor, popup);
    };
    window.addEventListener('resize', onReposition);
    window.addEventListener('scroll', onScroll, true);
    dialog?.addEventListener('close', onParentDialogClose);

    active = {
      input,
      anchor,
      popup,
      dialog,
      ymMode: false,
      state: {
        selected: parsed,
        viewYear: parsed ? parsed.year : now.year,
        viewMonth: parsed ? parsed.month : now.month,
      },
      positionCleanup() {
        window.removeEventListener('resize', onReposition);
        window.removeEventListener('scroll', onScroll, true);
      },
    };
    input.setAttribute('aria-expanded', 'true');
    renderPopover();
  }

  function attach(input, options = {}) {
    if (!(input instanceof HTMLInputElement)) return input;
    if (input.dataset.tbdBound === '1') return input;

    const rawAttrType = (options.kind || input.dataset.tbdType || input.getAttribute('type') || input.type || '').toLowerCase();
    if (!SUPPORTED.has(rawAttrType)) return input;

    const stepAttr = options.step !== undefined ? String(options.step) : input.getAttribute('step');
    const initialVal = input.value;
    const hasSeconds = options.seconds !== undefined
      ? Boolean(options.seconds)
      : (rawAttrType !== 'date' && (
        (stepAttr !== null && stepAttr !== '' && Number(stepAttr) > 0 && Number(stepAttr) < 60)
        || /:\d{2}:\d{2}/.test(initialVal)
      ));
    const sep = options.sep || input.dataset.tbdSep || ' ';

    input.dataset.tbdBound = '1';
    input.dataset.tbdKind = rawAttrType;
    input.dataset.tbdSeconds = hasSeconds ? '1' : '0';
    input.dataset.tbdSep = sep;
    input.classList.add('tbd-input');

    // Convert native date/time/datetime-local to plain text so WebKitGTK never instantiates heavy GTK widgets.
    if (input.type !== 'text') {
      const hadDefaultAttr = input.hasAttribute('value');
      const rawDefault = input.getAttribute('value') || '';
      input.type = 'text';
      if (initialVal) {
        const parsed = parseValue(rawAttrType, initialVal);
        const normalized = parsed ? formatValue(rawAttrType, parsed, hasSeconds, sep) : initialVal;
        setInputValue(input, normalized, false);
        if (hadDefaultAttr && rawDefault === initialVal) {
          input.defaultValue = normalized;
        }
      }
    }

    input.autocomplete = 'off';
    input.spellcheck = false;
    input.setAttribute('aria-haspopup', 'dialog');
    input.setAttribute('aria-expanded', 'false');
    if (!input.placeholder) {
      input.placeholder = rawAttrType === 'date'
        ? 'YYYY-MM-DD'
        : rawAttrType === 'time'
          ? (hasSeconds ? 'HH:mm:ss' : 'HH:mm')
          : (hasSeconds ? 'YYYY-MM-DD HH:mm:ss' : 'YYYY-MM-DD HH:mm');
    }

    // Override showPicker so legacy callers open our lightweight popover.
    input.showPicker = () => openPopover(input, options.anchor);

    // Provide compatible valueAsNumber getter for legacy comparison code.
    try {
      Object.defineProperty(input, 'valueAsNumber', {
        configurable: true,
        get() {
          return parseTimestamp(rawAttrType, this.value);
        },
      });
    } catch {}

    const syncLiveFromTyping = () => {
      if (!active || active.input !== input) return;
      const parsed = parseValue(rawAttrType, input.value);
      if (parsed) {
        active.state.selected = parsed;
        active.state.viewYear = parsed.year;
        active.state.viewMonth = parsed.month;
        renderPopover();
      } else if (!input.value.trim()) {
        active.state.selected = null;
        renderPopover();
      }
    };

    const normalizeOnCommit = () => {
      const raw = input.value.trim();
      if (!raw) return;
      const parsed = parseValue(rawAttrType, raw);
      if (parsed) {
        const normalized = formatValue(rawAttrType, parsed, hasSeconds, sep);
        if (normalized !== input.value) setInputValue(input, normalized, true);
      }
    };

    input.addEventListener('click', () => {
      openPopover(input, options.anchor);
    });
    input.addEventListener('input', syncLiveFromTyping);
    input.addEventListener('blur', normalizeOnCommit);
    input.addEventListener('keydown', e => {
      if (e.isComposing) return;
      if (e.key === 'ArrowDown' || e.key === 'F4') {
        e.preventDefault();
        openPopover(input, options.anchor);
      } else if (e.key === 'Enter') {
        normalizeOnCommit();
        if (active?.input === input) {
          e.preventDefault();
          closePopover(false);
        }
      } else if (e.key === 'Tab') {
        if (active?.input === input) closePopover(false);
      }
    });

    return input;
  }

  function attachAll(root = document) {
    if (!root || typeof root.querySelectorAll !== 'function') return;
    const selector = 'input[type="date"],input[type="time"],input[type="datetime-local"],input[data-tbd-type]';
    if (root instanceof HTMLInputElement && root.matches(selector)) {
      attach(root);
      return;
    }
    for (const el of root.querySelectorAll(selector)) {
      attach(el);
    }
  }

  document.addEventListener('pointerdown', e => {
    if (!active) return;
    if (active.popup.contains(e.target) || active.input.contains(e.target) || active.anchor.contains(e.target)) return;
    closePopover(false);
  }, true);

  document.addEventListener('keydown', e => {
    if (e.key === 'Escape' && active) {
      e.preventDefault();
      e.stopPropagation();
      closePopover(true);
    }
  }, true);

  function startObserver() {
    attachAll(document);
    if (typeof MutationObserver === 'undefined' || !document.documentElement) return;
    const obs = new MutationObserver(mutations => {
      for (const m of mutations) {
        if (m.type === 'attributes' && m.target instanceof HTMLInputElement) {
          attach(m.target);
          continue;
        }
        for (const node of m.addedNodes) {
          if (node.nodeType !== 1) continue;
          attachAll(node);
        }
      }
    });
    obs.observe(document.documentElement, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ['type', 'data-tbd-type'],
    });
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', startObserver, { once: true });
  } else {
    startObserver();
  }

  window.ToolboxDateTimePicker = {
    attach,
    attachAll,
    open: openPopover,
    close: closePopover,
    parseValue,
    formatValue,
    parseTimestamp,
  };
})();
