/* Unified update check / chunked download / install dialog for all tool_box desktop apps.
 * Exposes window.ToolboxUpdaterDialog.create(options).
 * Zero dependencies, CSP-safe (no inline <style>, no eval).
 */
(function (global) {
  'use strict';

  function formatBytes(bytes) {
    var n = Number(bytes);
    if (!Number.isFinite(n) || n <= 0) return '0 B';
    if (n >= 1024 * 1024) return (n / (1024 * 1024)).toFixed(1) + ' MiB';
    if (n >= 1024) return (n / 1024).toFixed(0) + ' KiB';
    return n + ' B';
  }

  function formatSpeed(bps) {
    var n = Number(bps);
    if (!Number.isFinite(n) || n <= 0) return '';
    if (n >= 1024 * 1024) return (n / (1024 * 1024)).toFixed(1) + ' MiB/s';
    if (n >= 1024) return (n / 1024).toFixed(0) + ' KiB/s';
    return Math.round(n) + ' B/s';
  }

  function formatDateTime(iso) {
    if (!iso) return '';
    var d = new Date(iso);
    if (Number.isNaN(d.getTime())) return String(iso);
    var pad = function (v) { return String(v).padStart(2, '0'); };
    return (
      d.getFullYear() + '-' + pad(d.getMonth() + 1) + '-' + pad(d.getDate()) + ' ' +
      pad(d.getHours()) + ':' + pad(d.getMinutes())
    );
  }

  function formatPlatform(platform, arch) {
    if (!platform && !arch) return '';
    var p = platform === 'win32' ? 'Windows' : platform === 'darwin' ? 'macOS' : platform === 'linux' ? 'Linux' : platform || '';
    return arch ? p + ' / ' + arch : p;
  }

  function formatError(err) {
    if (!err) return '未知错误';
    if (typeof err === 'string') return err;
    if (err instanceof Error && err.message) return err.message;
    if (typeof err.message === 'string') return err.message;
    try { return JSON.stringify(err); } catch (_) { return String(err); }
  }

  function isCancelledError(err) {
    var text = formatError(err);
    return text.indexOf('已取消') >= 0 || text.indexOf('取消下载') >= 0;
  }

  function normalizeCheck(raw, fallbackCurrent) {
    if (!raw || typeof raw !== 'object') return {};
    return {
      status: raw.status || 'up-to-date',
      currentVersion: raw.current_version || raw.currentVersion || fallbackCurrent || '',
      latestVersion: raw.latest_version || raw.latestVersion || '',
      notes: raw.notes || '',
      notesHtml: raw.notes_html || raw.notesHtml || '',
      publishedAt: raw.published_at || raw.publishedAt || '',
      releaseUrl: raw.release_url || raw.releaseUrl || '',
      assetName: raw.asset || raw.assetName || '',
      platform: raw.platform || '',
      arch: raw.arch || '',
      supported: Boolean(raw.supported),
      checkedAt: raw.checked_at || raw.checkedAt || new Date().toISOString(),
      isPackaged: raw.isPackaged,
      autoCheck: raw.autoCheck,
    };
  }

  function normalizeProgress(raw) {
    if (!raw || typeof raw !== 'object') return null;
    return {
      phase: raw.phase || 'download',
      current: Number(raw.current != null ? raw.current : raw.downloadedBytes) || 0,
      total: Number(raw.total != null ? raw.total : raw.size) || 0,
      percent: Number(raw.percent != null ? raw.percent : raw.progress) || 0,
      speedBps: Number(raw.speed_bps != null ? raw.speed_bps : raw.speedBps) || 0,
      chunksDone: Number(raw.chunks_done != null ? raw.chunks_done : raw.chunksDone) || 0,
      chunksTotal: Number(raw.chunks_total != null ? raw.chunks_total : raw.chunksTotal) || 0,
      concurrency: Number(raw.concurrency) || 0,
      resumed: Boolean(raw.resumed),
      retrying: Boolean(raw.retrying),
      attempt: Number(raw.attempt) || 0,
      maxAttempts: Number(raw.max_attempts != null ? raw.max_attempts : raw.maxAttempts) || 0,
      reason: raw.reason || raw.retryReason || '',
    };
  }

  function createDialogDom(appName) {
    var dlg = document.createElement('dialog');
    dlg.className = 'tbu-dialog';
    dlg.tabIndex = -1;
    dlg.setAttribute('aria-label', '软件更新');
    dlg.innerHTML =
      '<header class="tbu-header">' +
        '<div class="tbu-title-wrap">' +
          '<span class="tbu-title-icon" aria-hidden="true">' +
            '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round">' +
              '<path d="M12 3v12"></path>' +
              '<path d="m7 10 5 5 5-5"></path>' +
              '<path d="M5 20h14"></path>' +
            '</svg>' +
          '</span>' +
          '<h3 class="tbu-title">软件更新' + (appName ? ' <span class="tbu-app-name">· ' + escapeHtml(appName) + '</span>' : '') + '</h3>' +
        '</div>' +
        '<button type="button" class="tbu-close" data-tbu="close" aria-label="关闭软件更新" title="关闭">×</button>' +
      '</header>' +
      '<div class="tbu-body">' +
        '<section class="tbu-summary" data-tbu="summary">' +
          '<div class="tbu-summary-top">' +
            '<div class="tbu-versions">' +
              '<span class="tbu-ver-num" data-tbu="cur-ver">—</span>' +
              '<span class="tbu-ver-arrow tbu-hidden" data-tbu="ver-arrow">→</span>' +
              '<span class="tbu-ver-num tbu-ver-latest tbu-hidden" data-tbu="latest-ver">—</span>' +
              '<span class="tbu-pill tbu-hidden" data-tbu="platform-pill"></span>' +
              '<span class="tbu-pill" data-tbu="status-pill">待检查</span>' +
            '</div>' +
            '<div class="tbu-badges">' +
              '<span class="tbu-published tbu-hidden" data-tbu="published-at"></span>' +
            '</div>' +
          '</div>' +
          '<div class="tbu-status-line" role="status" data-tbu="banner">' +
            '<span class="tbu-dot" data-tbu="banner-dot"></span>' +
            '<span class="tbu-spinner tbu-hidden" data-tbu="banner-spinner"></span>' +
            '<p class="tbu-banner-text" data-tbu="banner-text">点击「重新检查」获取最新版本信息。</p>' +
          '</div>' +
        '</section>' +
        '<section class="tbu-progress-panel tbu-hidden" data-tbu="progress-panel">' +
          '<div class="tbu-progress-head">' +
            '<span class="tbu-progress-phase" data-tbu="progress-phase">准备下载…</span>' +
            '<span class="tbu-progress-speed" data-tbu="progress-speed"></span>' +
          '</div>' +
          '<div class="tbu-progress-track" data-tbu="progress-track">' +
            '<div class="tbu-progress-fill" data-tbu="progress-fill"></div>' +
          '</div>' +
          '<div class="tbu-progress-foot">' +
            '<span data-tbu="progress-detail"></span>' +
            '<span class="tbu-progress-pct" data-tbu="progress-pct">0%</span>' +
          '</div>' +
        '</section>' +
        '<section class="tbu-notes-wrap tbu-hidden" data-tbu="notes-wrap">' +
          '<div class="tbu-notes-head">' +
            '<span class="tbu-notes-label">更新说明</span>' +
            '<span class="tbu-asset-name tbu-hidden" data-tbu="asset-name"></span>' +
          '</div>' +
          '<div class="tbu-notes" data-tbu="notes"></div>' +
        '</section>' +
        '<div class="tbu-hints tbu-hidden" data-tbu="hints"></div>' +
        '<label class="tbu-auto-check tbu-hidden" data-tbu="auto-check-wrap">' +
          '<input type="checkbox" data-tbu="auto-check-input" />' +
          '<span data-tbu="auto-check-label">启动时自动检查更新</span>' +
        '</label>' +
      '</div>' +
      '<footer class="tbu-footer">' +
        '<div class="tbu-footer-left">' +
          '<button type="button" class="tbu-btn" data-tbu="btn-recheck">重新检查</button>' +
          '<button type="button" class="tbu-btn tbu-btn-ghost tbu-hidden" data-tbu="btn-release">查看发布页</button>' +
          '<button type="button" class="tbu-btn tbu-btn-ghost tbu-hidden" data-tbu="btn-reveal">打开安装包</button>' +
        '</div>' +
        '<div class="tbu-footer-right">' +
          '<button type="button" class="tbu-btn tbu-btn-danger tbu-hidden" data-tbu="btn-cancel">取消下载</button>' +
          '<button type="button" class="tbu-btn" data-tbu="btn-close">关闭</button>' +
          '<button type="button" class="tbu-btn tbu-btn-primary tbu-hidden" data-tbu="btn-primary">下载更新</button>' +
        '</div>' +
      '</footer>';
    document.body.appendChild(dlg);
    return dlg;
  }

  function escapeHtml(text) {
    return String(text || '')
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;');
  }

  function create(options) {
    var opts = options || {};
    var dlg = createDialogDom(opts.appName || '');
    var q = function (key) { return dlg.querySelector('[data-tbu="' + key + '"]'); };

    var el = {
      closeX: q('close'),
      summary: q('summary'),
      curVer: q('cur-ver'),
      verArrow: q('ver-arrow'),
      latestVer: q('latest-ver'),
      platformPill: q('platform-pill'),
      statusPill: q('status-pill'),
      publishedAt: q('published-at'),
      assetName: q('asset-name'),
      banner: q('banner'),
      bannerDot: q('banner-dot'),
      bannerSpinner: q('banner-spinner'),
      bannerText: q('banner-text'),
      progressPanel: q('progress-panel'),
      progressPhase: q('progress-phase'),
      progressSpeed: q('progress-speed'),
      progressTrack: q('progress-track'),
      progressFill: q('progress-fill'),
      progressDetail: q('progress-detail'),
      progressPct: q('progress-pct'),
      notesWrap: q('notes-wrap'),
      notes: q('notes'),
      hints: q('hints'),
      autoCheckWrap: q('auto-check-wrap'),
      autoCheckInput: q('auto-check-input'),
      autoCheckLabel: q('auto-check-label'),
      btnRecheck: q('btn-recheck'),
      btnRelease: q('btn-release'),
      btnReveal: q('btn-reveal'),
      btnCancel: q('btn-cancel'),
      btnClose: q('btn-close'),
      btnPrimary: q('btn-primary'),
    };

    var state = {
      status: 'idle', // idle | checking | up-to-date | no_release | available | downloading | ready | installing | error
      currentVersion: opts.currentVersion || '',
      latestVersion: '',
      notes: '',
      notesHtml: '',
      publishedAt: '',
      checkedAt: '',
      releaseUrl: '',
      assetName: '',
      platform: '',
      arch: '',
      supported: false,
      isPackaged: undefined,
      installerPath: '',
      size: 0,
      cached: false,
      error: '',
      progress: null,
      cancelling: false,
      autoCheck: opts.autoCheck ? Boolean(opts.autoCheck.checked) : undefined,
      savingAutoCheck: false,
    };

    var externalMode = Boolean(opts.externalMode);
    var destroyed = false;
    var activeRunId = 0;
    var autoCheckReadId = 0;
    // A supported installer can be older than this client. Only an explicit
    // upgrade offer may survive a failed download or installation for retry.
    var offeredVersion = '';
    var trigger = opts.trigger;
    var startupTimer;
    var originalTrigger;

    function canUpgrade() {
      return Boolean(state.supported && offeredVersion && offeredVersion === state.latestVersion);
    }

    function renderTrigger() {
      if (!trigger) return;
      var offered = canUpgrade() && state.status !== 'idle';
      if (!offered) {
        if (originalTrigger) {
          trigger.replaceChildren(...originalTrigger.children);
          trigger.hidden = originalTrigger.hidden;
          trigger.classList.remove('tbu-has-update');
          for (var name of ['title', 'aria-label']) {
            var value = originalTrigger[name];
            if (value === null) trigger.removeAttribute(name);
            else trigger.setAttribute(name, value);
          }
          originalTrigger = null;
        }
        return;
      }
      if (!originalTrigger) {
        originalTrigger = {
          children: Array.from(trigger.childNodes),
          hidden: trigger.hidden,
          title: trigger.getAttribute('title'),
          'aria-label': trigger.getAttribute('aria-label'),
        };
        trigger.replaceChildren(document.createElement('span'));
        trigger.classList.add('tbu-has-update');
        trigger.hidden = false;
      }
      var label = state.status === 'ready' ? '安装' : '新版本';
      trigger.firstChild.textContent = label + ' v' + state.latestVersion;
      trigger.title = '检测到新版本 v' + state.latestVersion + '，点击查看更新';
      trigger.setAttribute('aria-label', trigger.title);
    }

    function isBusy() {
      return state.status === 'checking' || state.status === 'downloading' || state.status === 'installing';
    }

    function canClose() {
      return state.status !== 'downloading' && state.status !== 'installing';
    }

    function emitStateChange() {
      if (typeof opts.onStateChange === 'function') {
        try { opts.onStateChange(Object.assign({}, state)); } catch (_) {}
      }
    }

    function setBanner(tone, text, spinning) {
      el.summary.className = 'tbu-summary' + (tone ? ' tbu-tone-' + tone : '');
      el.banner.setAttribute('role', tone === 'danger' ? 'alert' : 'status');
      el.bannerDot.classList.toggle('tbu-hidden', Boolean(spinning));
      el.bannerSpinner.classList.toggle('tbu-hidden', !spinning);
      el.bannerText.textContent = text;
    }

    function setStatusPill(tone, text) {
      el.statusPill.className = 'tbu-pill' + (tone ? ' tbu-pill-' + tone : '');
      el.statusPill.textContent = text;
    }

    function renderProgress() {
      var show = state.status === 'downloading' || state.status === 'ready';
      el.progressPanel.classList.toggle('tbu-hidden', !show);
      if (!show) return;

      if (state.status === 'ready') {
        el.progressTrack.classList.remove('tbu-indeterminate');
        el.progressFill.style.width = '100%';
        el.progressPhase.textContent = state.cached ? '本地校验缓存已就绪' : '下载与 SHA-256 校验已完成';
        el.progressSpeed.textContent = state.size ? formatBytes(state.size) : '';
        el.progressDetail.textContent = state.cached
          ? '已复用本地已校验安装包，无需重复下载'
          : '安装包完整性校验通过，可立即安装';
        el.progressPct.textContent = '100%';
        return;
      }

      var p = state.progress || { phase: 'metadata', percent: 0, current: 0, total: 0 };
      if (state.cancelling) {
        el.progressTrack.classList.add('tbu-indeterminate');
        el.progressPhase.textContent = '正在取消下载…';
        el.progressSpeed.textContent = '';
        el.progressDetail.textContent = '已保留断点缓存，下次可继续下载';
        el.progressPct.textContent = Math.max(0, Math.min(100, Math.round(p.percent || 0))) + '%';
        return;
      }

      if (p.phase === 'metadata') {
        el.progressTrack.classList.add('tbu-indeterminate');
        el.progressPhase.textContent = '正在获取更新元数据与校验信息…';
        el.progressSpeed.textContent = '';
        el.progressDetail.textContent = '校验目标平台与安装包摘要';
        el.progressPct.textContent = '0%';
        return;
      }

      if (p.phase === 'verified') {
        el.progressTrack.classList.remove('tbu-indeterminate');
        el.progressFill.style.width = '100%';
        el.progressPhase.textContent = 'SHA-256 校验通过，正在整理安装包…';
        el.progressSpeed.textContent = '';
        el.progressDetail.textContent = p.total ? formatBytes(p.total) + ' / ' + formatBytes(p.total) : '校验完成';
        el.progressPct.textContent = '100%';
        return;
      }

      el.progressTrack.classList.remove('tbu-indeterminate');
      var pct = Math.max(0, Math.min(100, Math.round(p.percent || 0)));
      el.progressFill.style.width = pct + '%';
      el.progressPct.textContent = pct + '%';

      var hasChunks = p.chunksTotal > 1;
      var chunkTag = hasChunks ? '分片 ' + p.chunksDone + '/' + p.chunksTotal : '';
      if (p.retrying) {
        var attemptLabel = p.attempt && p.maxAttempts ? '（第 ' + p.attempt + '/' + p.maxAttempts + ' 次）' : '';
        el.progressPhase.textContent = '网络波动，正在自动重连' + attemptLabel + (chunkTag ? ' · ' + chunkTag : '');
        el.progressSpeed.textContent = '重连中';
      } else if (p.resumed) {
        el.progressPhase.textContent = hasChunks ? '并发分片断点续传中 · ' + chunkTag : '正在从断点续传…';
        el.progressSpeed.textContent = formatSpeed(p.speedBps);
      } else if (hasChunks) {
        var conc = p.concurrency > 1 ? p.concurrency + ' 路并发分片' : '分片下载中';
        el.progressPhase.textContent = conc + ' · ' + chunkTag;
        el.progressSpeed.textContent = formatSpeed(p.speedBps);
      } else {
        el.progressPhase.textContent = '正在下载安装包…';
        el.progressSpeed.textContent = formatSpeed(p.speedBps);
      }

      var detailParts = [];
      if (p.total > 0) {
        detailParts.push(formatBytes(p.current) + ' / ' + formatBytes(p.total));
      } else if (p.current > 0) {
        detailParts.push('已下载 ' + formatBytes(p.current));
      }
      if (p.resumed) {
        detailParts.push('已复用断点缓存');
      } else if (p.retrying && p.reason) {
        detailParts.push(p.reason);
      } else if (hasChunks) {
        detailParts.push('支持断点续传');
      }
      el.progressDetail.textContent = detailParts.join(' · ') || '正在建立连接…';
    }

    function renderNotes() {
      var hasNotes = Boolean((state.notesHtml && state.notesHtml.trim()) || (state.notes && state.notes.trim()));
      el.notesWrap.classList.toggle('tbu-hidden', !hasNotes);
      if (!hasNotes) return;
      if (state.notesHtml && state.notesHtml.trim()) {
        el.notes.innerHTML = state.notesHtml;
      } else {
        el.notes.textContent = state.notes;
      }
    }

    function renderHints() {
      var lines = [];
      if (state.isPackaged === false && opts.sourceHint) {
        lines.push({ text: opts.sourceHint, warn: true });
      }
      if (state.status === 'ready' && opts.installHint) {
        lines.push({ text: opts.installHint, warn: false });
      }
      if (state.checkedAt && state.status !== 'checking') {
        lines.push({ text: '上次检查：' + formatDateTime(state.checkedAt) + ' · 安装前自动校验文件大小与 SHA-256', warn: false });
      }
      el.hints.innerHTML = '';
      if (!lines.length) {
        el.hints.classList.add('tbu-hidden');
        return;
      }
      el.hints.classList.remove('tbu-hidden');
      lines.forEach(function (item) {
        var p = document.createElement('p');
        p.className = 'tbu-hint' + (item.warn ? ' tbu-hint-warn' : '');
        p.textContent = item.text;
        el.hints.appendChild(p);
      });
    }

    function renderAutoCheck() {
      if (!opts.autoCheck) {
        el.autoCheckWrap.classList.add('tbu-hidden');
        return;
      }
      el.autoCheckWrap.classList.remove('tbu-hidden');
      el.autoCheckLabel.textContent = opts.autoCheck.label || '启动时自动检查更新';
      el.autoCheckInput.checked = Boolean(state.autoCheck);
      el.autoCheckInput.disabled = Boolean(state.savingAutoCheck);
    }

    function render() {
      if (destroyed) return;
      // Compact summary strip
      el.curVer.textContent = state.currentVersion ? 'v' + state.currentVersion : '—';
      var showLatest = Boolean(state.latestVersion && state.latestVersion !== state.currentVersion &&
        (state.status === 'available' || canUpgrade()));
      el.verArrow.classList.toggle('tbu-hidden', !showLatest);
      el.latestVer.classList.toggle('tbu-hidden', !showLatest);
      el.latestVer.textContent = state.latestVersion ? 'v' + state.latestVersion : '—';

      var platText = formatPlatform(state.platform, state.arch);
      el.platformPill.classList.toggle('tbu-hidden', !platText);
      el.platformPill.textContent = platText;

      var pubText = state.publishedAt ? formatDateTime(state.publishedAt) : '';
      el.publishedAt.textContent = pubText;
      el.publishedAt.classList.toggle('tbu-hidden', !pubText);
      el.assetName.textContent = state.assetName || '';
      el.assetName.title = state.assetName || '';
      el.assetName.classList.toggle('tbu-hidden', !state.assetName);

      // Status pill + banner
      switch (state.status) {
        case 'checking':
          setStatusPill('accent', '检查中');
          setBanner('accent', '正在连接更新服务并比对版本信息…', true);
          break;
        case 'up-to-date':
          setStatusPill('ok', '已是最新');
          setBanner('ok', '当前版本 v' + (state.currentVersion || '') + ' 无需更新，当前平台暂无更高版本。', false);
          break;
        case 'no_release':
          setStatusPill('', '暂无当前平台包');
          setBanner('', '暂时没有适用于当前系统和架构的正式安装包。', false);
          break;
        case 'available':
          if (state.supported) {
            setStatusPill('accent', '发现新版本');
            setBanner('accent', '检测到新版本 v' + state.latestVersion + '，这是当前平台最新可用的安装包。', false);
          } else {
            setStatusPill('warn', '暂无当前平台包');
            setBanner('warn', state.error || '发现新版本 v' + state.latestVersion + '，但当前平台暂未提供安装包，可前往发布页查看。', false);
          }
          break;
        case 'downloading':
          setStatusPill('accent', state.cancelling ? '取消中' : '下载中');
          setBanner('accent', state.cancelling ? '正在中止下载任务并保存已完成分片…' : '正在下载 v' + state.latestVersion + ' 安装包，完成后自动校验 SHA-256…', true);
          break;
        case 'ready':
          setStatusPill('ok', '准备安装');
          setBanner(
            'ok',
            state.cached
              ? '检测到本地已校验的 v' + state.latestVersion + ' 安装包（' + formatBytes(state.size) + '），点击「退出并安装」即可升级。'
              : 'v' + state.latestVersion + ' 已下载并通过 SHA-256 校验（' + formatBytes(state.size) + '），点击「退出并安装」开始升级。',
            false
          );
          break;
        case 'installing': {
          setStatusPill('accent', '安装中');
          var installMsg = state.platform === 'linux'
            ? '正在安装更新，请在系统弹窗中完成授权；安装完成后将自动重启应用…'
            : state.platform === 'darwin'
              ? '正在替换应用程序并重新启动…'
              : '正在启动安装程序，应用即将退出…';
          setBanner('accent', installMsg, true);
          break;
        }
        case 'installed':
          setStatusPill('ok', '已安装');
          setBanner('ok', state.installMessage, false);
          break;
        case 'service-pending':
          setStatusPill('warn', '等待服务恢复');
          setBanner('warn', state.installMessage, false);
          break;
        case 'error':
          setStatusPill('danger', '更新失败');
          setBanner('danger', state.error || '更新操作失败，请稍后重试。', false);
          break;
        default:
          setStatusPill('', '待检查');
          setBanner('', '点击「重新检查」获取最新版本信息。', false);
          break;
      }

      renderProgress();
      renderNotes();
      renderHints();
      renderAutoCheck();

      // Buttons
      var busy = isBusy();
      el.closeX.disabled = !canClose();
      el.btnClose.disabled = !canClose();
      el.btnClose.classList.toggle('tbu-hidden', state.status === 'downloading');

      el.btnRecheck.disabled = busy || state.status === 'ready';
      el.btnRecheck.classList.toggle('tbu-hidden', state.status === 'downloading' || state.status === 'installing');

      var hasReleaseLink = Boolean(typeof opts.openRelease === 'function' && state.releaseUrl);
      el.btnRelease.classList.toggle('tbu-hidden', !hasReleaseLink || state.status === 'downloading' || state.status === 'installing');
      el.btnRelease.disabled = state.status === 'installing';

      var hasInstaller = Boolean(canUpgrade() && state.installerPath && (state.status === 'ready' || state.status === 'error'));
      var canReveal = Boolean(typeof opts.revealInstaller === 'function' && hasInstaller);
      el.btnReveal.classList.toggle('tbu-hidden', !canReveal);
      el.btnReveal.disabled = state.status === 'installing';
      if (opts.revealLabel) el.btnReveal.textContent = opts.revealLabel;

      var canCancel = Boolean(typeof opts.cancel === 'function' && state.status === 'downloading');
      el.btnCancel.classList.toggle('tbu-hidden', !canCancel);
      el.btnCancel.disabled = state.cancelling;

      // Primary action button
      if (state.status === 'available' && canUpgrade()) {
        el.btnPrimary.classList.remove('tbu-hidden');
        el.btnPrimary.disabled = false;
        el.btnPrimary.textContent = '下载更新';
        el.btnPrimary.dataset.action = 'download';
      } else if (hasInstaller) {
        el.btnPrimary.classList.remove('tbu-hidden');
        el.btnPrimary.disabled = false;
        el.btnPrimary.textContent = '退出并安装';
        el.btnPrimary.dataset.action = 'install';
      } else if (state.status === 'error' && canUpgrade()) {
        el.btnPrimary.classList.remove('tbu-hidden');
        el.btnPrimary.disabled = false;
        el.btnPrimary.textContent = '重试下载';
        el.btnPrimary.dataset.action = 'download';
      } else if (state.status === 'downloading') {
        el.btnPrimary.classList.remove('tbu-hidden');
        el.btnPrimary.disabled = true;
        el.btnPrimary.textContent = state.cancelling ? '正在取消…' : '下载中…';
        el.btnPrimary.dataset.action = '';
      } else if (state.status === 'installing') {
        el.btnPrimary.classList.remove('tbu-hidden');
        el.btnPrimary.disabled = true;
        el.btnPrimary.textContent = '正在安装…';
        el.btnPrimary.dataset.action = '';
      } else {
        el.btnPrimary.classList.add('tbu-hidden');
        el.btnPrimary.dataset.action = '';
      }

      renderTrigger();
      emitStateChange();
    }

    async function doCheck() {
      if (destroyed || typeof opts.check !== 'function' || isBusy() || state.status === 'ready') return;
      offeredVersion = '';
      if (externalMode) {
        try {
          await opts.check();
        } catch (err) {
          state.status = 'error';
          state.error = formatError(err);
          render();
        }
        return;
      }
      var runId = ++activeRunId;
      state.status = 'checking';
      state.latestVersion = '';
      state.supported = false;
      state.notes = state.notesHtml = state.assetName = state.publishedAt = state.releaseUrl = '';
      state.error = '';
      state.progress = null;
      state.installerPath = '';
      state.cached = false;
      state.cancelling = false;
      render();
      try {
        var raw = await opts.check();
        if (runId !== activeRunId) return;
        var info = normalizeCheck(raw, state.currentVersion);
        state.currentVersion = info.currentVersion || state.currentVersion;
        state.latestVersion = info.latestVersion || '';
        state.notes = info.notes || '';
        state.notesHtml = info.notesHtml || '';
        state.publishedAt = info.publishedAt || '';
        state.releaseUrl = info.releaseUrl || '';
        state.assetName = info.assetName || '';
        state.platform = info.platform || state.platform;
        state.arch = info.arch || state.arch;
        state.supported = info.supported;
        state.checkedAt = info.checkedAt || new Date().toISOString();
        state.status = info.status || 'up-to-date';
        if (state.status === 'available' && state.supported) offeredVersion = state.latestVersion;
        state.error = '';
        render();
      } catch (err) {
        if (runId !== activeRunId) return;
        if (isCancelledError(err)) {
          state.status = 'idle';
          state.error = '';
        } else {
          state.status = 'error';
          state.error = formatError(err);
          state.checkedAt = new Date().toISOString();
        }
        render();
      }
    }

    async function doDownload() {
      if (typeof opts.download !== 'function' || !canUpgrade() || isBusy() || state.installerPath) return;
      if (externalMode) {
        try {
          await opts.download(state.latestVersion);
        } catch (err) {
          state.status = 'error';
          state.error = formatError(err);
          render();
        }
        return;
      }
      var runId = ++activeRunId;
      state.status = 'downloading';
      state.error = '';
      state.installerPath = '';
      state.cached = false;
      state.cancelling = false;
      state.progress = { phase: 'metadata', percent: 0, current: 0, total: 0 };
      render();
      try {
        var res = await opts.download(state.latestVersion, function (rawProg) {
          if (runId !== activeRunId || state.status !== 'downloading') return;
          state.progress = normalizeProgress(rawProg);
          renderProgress();
        });
        if (runId !== activeRunId) return;
        state.status = 'ready';
        state.installerPath = (res && (res.installer_path || res.installerPath)) || '';
        state.size = Number((res && res.size) || (state.progress && state.progress.total) || 0);
        state.cached = Boolean(res && res.cached);
        state.error = '';
        render();
      } catch (err) {
        if (runId !== activeRunId) return;
        state.cancelling = false;
        if (isCancelledError(err)) {
          state.status = state.latestVersion ? 'available' : 'idle';
          state.error = '';
          state.progress = null;
        } else {
          state.status = 'error';
          state.error = formatError(err);
        }
        render();
      }
    }

    async function doCancel() {
      if (typeof opts.cancel !== 'function' || state.status !== 'downloading' || state.cancelling) return;
      var runId = activeRunId;
      state.cancelling = true;
      render();
      try {
        await opts.cancel();
      } catch (err) {
        if (runId !== activeRunId || state.status !== 'downloading') return;
        state.cancelling = false;
        state.error = formatError(err);
        render();
      }
    }

    async function doInstall() {
      if (typeof opts.install !== 'function' || !canUpgrade() || !state.installerPath || isBusy()) return;
      if (externalMode) {
        try {
          await opts.install({ version: state.latestVersion, installerPath: state.installerPath });
        } catch (err) {
          state.status = 'error';
          state.error = formatError(err);
          render();
        }
        return;
      }
      var runId = ++activeRunId;
      state.status = 'installing';
      state.error = '';
      render();
      try {
        var result = await opts.install({ version: state.latestVersion, installerPath: state.installerPath });
        if (runId === activeRunId && result && (result.status === 'installed' || result.status === 'service-pending')) {
          state.status = result.status;
          offeredVersion = '';
          state.installMessage = result.message;
          state.installerPath = '';
          render();
        }
      } catch (err) {
        if (runId !== activeRunId) return;
        state.status = 'error';
        state.error = formatError(err);
        render();
      }
    }

    function open(openOpts) {
      if (destroyed) return;
      var o = openOpts || {};
      if (!dlg.open) {
        dlg.showModal();
        if (typeof dlg.focus === 'function') dlg.focus({ preventScroll: true });
        if (!state.savingAutoCheck && opts.autoCheck && typeof opts.autoCheck.read === 'function') {
          var readId = ++autoCheckReadId;
          opts.autoCheck.read().then(function (enabled) {
            if (readId !== autoCheckReadId || !dlg.open) return;
            state.autoCheck = enabled;
            renderAutoCheck();
          }).catch(function () { /* Keep the last known setting if persistence is unavailable. */ });
        }
      }
      render();
      var shouldCheck = o.forceCheck || ['idle', 'up-to-date', 'no_release', 'error'].includes(state.status);
      if (shouldCheck && !o.skipCheck && !isBusy() && state.status !== 'ready') {
        void doCheck();
      }
    }

    function close() {
      if (!canClose()) return false;
      if (dlg.open) dlg.close();
      return true;
    }

    function applyExternalState(raw) {
      if (destroyed || !raw || typeof raw !== 'object') return;
      if (state.status !== (raw.status || 'idle')) ++activeRunId;
      state.status = raw.status || 'idle';
      state.currentVersion = raw.currentVersion || raw.current_version || state.currentVersion;
      state.latestVersion = raw.latestVersion || raw.latest_version || '';
      state.notes = raw.notes || '';
      state.notesHtml = raw.notesHtml || raw.notes_html || '';
      state.publishedAt = raw.publishedAt || raw.published_at || '';
      state.checkedAt = raw.checkedAt || raw.checked_at || '';
      state.releaseUrl = raw.releaseUrl || raw.release_url || '';
      state.assetName = raw.assetName || raw.asset || '';
      state.platform = raw.platform || state.platform;
      state.arch = raw.arch || state.arch;
      state.supported = Boolean(raw.supported);
      if (state.status !== 'error') {
        offeredVersion = state.supported && ['available', 'downloading', 'ready', 'installing'].includes(state.status)
          ? state.latestVersion : '';
      }
      state.isPackaged = raw.isPackaged;
      state.installerPath = raw.installerPath || raw.installer_path || '';
      state.size = Number(raw.size) || 0;
      state.cached = Boolean(raw.cached);
      state.error = raw.error || '';
      if (raw.autoCheck !== undefined) state.autoCheck = Boolean(raw.autoCheck);
      if (state.status !== 'downloading') state.cancelling = false;
      if (state.status === 'downloading') {
        state.progress = normalizeProgress({
          phase: raw.phase || (raw.downloadedBytes > 0 ? 'download' : 'metadata'),
          current: raw.downloadedBytes,
          total: raw.size,
          percent: raw.progress,
          speedBps: raw.speedBps,
          chunksDone: raw.chunksDone,
          chunksTotal: raw.chunksTotal,
          concurrency: raw.concurrency,
          resumed: raw.resumed,
          retrying: raw.retrying,
          attempt: raw.attempt,
          maxAttempts: raw.maxAttempts,
          retryReason: raw.retryReason,
        });
      } else {
        state.progress = null;
      }
      render();
    }

    // A late error from a link or folder must not interrupt a newer operation.
    async function openTarget(action, value) {
      if (typeof action !== 'function' || !value || isBusy()) return;
      var runId = activeRunId;
      var status = state.status;
      try {
        await action(value);
      } catch (err) {
        if (runId !== activeRunId || status !== state.status) return;
        state.error = formatError(err);
        state.status = 'error';
        render();
      }
    }

    // Event bindings
    el.closeX.addEventListener('click', function () { close(); });
    el.btnClose.addEventListener('click', function () { close(); });
    dlg.addEventListener('cancel', function (event) {
      if (!canClose()) event.preventDefault();
    });
    dlg.addEventListener('click', function (event) {
      if (event.target === dlg) close();
    });
    el.btnRecheck.addEventListener('click', function () { void doCheck(); });
    el.btnCancel.addEventListener('click', function () { void doCancel(); });
    el.btnPrimary.addEventListener('click', function () {
      var action = el.btnPrimary.dataset.action;
      if (action === 'download') void doDownload();
      else if (action === 'install') void doInstall();
    });
    el.btnRelease.addEventListener('click', function () {
      void openTarget(opts.openRelease, state.releaseUrl);
    });
    el.btnReveal.addEventListener('click', function () {
      void openTarget(opts.revealInstaller, state.installerPath);
    });
    el.autoCheckInput.addEventListener('change', function () {
      if (!opts.autoCheck || typeof opts.autoCheck.onChange !== 'function') return;
      ++autoCheckReadId;
      var enabled = el.autoCheckInput.checked;
      state.autoCheck = enabled;
      state.savingAutoCheck = true;
      renderAutoCheck();
      Promise.resolve(opts.autoCheck.onChange(enabled))
        .catch(function (err) {
          if (destroyed) return;
          state.autoCheck = !enabled;
          state.error = formatError(err);
          render();
        })
        .finally(function () {
          if (destroyed) return;
          state.savingAutoCheck = false;
          renderAutoCheck();
        });
    });

    render();
    if (trigger) {
      trigger.addEventListener('click', open);
      // External hosts own their schedules and user preferences.
      if (!externalMode && !opts.autoCheck) {
        startupTimer = setTimeout(function () {
          if (state.status === 'idle') void doCheck();
        }, 2500);
      }
    }

    return {
      dialog: dlg,
      open: open,
      close: close,
      check: doCheck,
      applyExternalState: applyExternalState,
      getState: function () { return Object.assign({}, state); },
      destroy: function () {
        destroyed = true;
        clearTimeout(startupTimer);
        ++activeRunId;
        ++autoCheckReadId;
        if (trigger) {
          trigger.removeEventListener('click', open);
          state.status = 'idle';
          renderTrigger();
          trigger = null;
        }
        if (dlg.open) dlg.close();
        dlg.remove();
      },
    };
  }

  global.ToolboxUpdaterDialog = {
    create: create,
    formatBytes: formatBytes,
    formatSpeed: formatSpeed,
    formatDateTime: formatDateTime,
  };
})(typeof window !== 'undefined' ? window : globalThis);
