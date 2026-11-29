// Unified update checker UI for signal_replay_analysis_tool (powered by shared toolbox-updater).
const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);
const listen = (ev, cb) => window.__TAURI__.event.listen(ev, cb);

function escapeText(value) {
  return String(value ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;');
}

export function initUpdaterUI() {
  const triggerBtn = document.getElementById('checkUpdateBtn');
  if (!triggerBtn) return;

  const backdrop = document.createElement('div');
  backdrop.id = 'updaterModalBackdrop';
  backdrop.className = 'updater-backdrop hidden';
  backdrop.innerHTML = `
    <div class="updater-modal" role="dialog" aria-modal="true" aria-label="软件更新">
      <div class="updater-header">
        <div>
          <div class="updater-title">检查软件更新</div>
          <div id="updaterSubtitle" class="updater-subtitle"></div>
        </div>
        <button id="updaterCloseBtn" class="updater-close" title="关闭">×</button>
      </div>
      <div id="updaterStatus" class="updater-status">点击检查以连接更新服务器...</div>
      <div id="updaterProgressWrap" class="updater-progress-wrap hidden">
        <div class="updater-progress-bar"><div id="updaterProgressFill" class="updater-progress-fill"></div></div>
        <div id="updaterProgressText" class="updater-progress-text">0%</div>
      </div>
      <section id="updaterNotesSection" class="hidden" aria-labelledby="updaterNotesLabel">
        <strong id="updaterNotesLabel">更新说明</strong>
        <div id="updaterNotes" class="updater-notes"></div>
      </section>
      <div class="updater-footer">
        <button id="updaterRecheckBtn" class="tool-btn">重新检查</button>
        <div class="updater-footer-right">
          <button id="updaterDownloadBtn" class="primary-btn hidden">下载更新</button>
          <button id="updaterInstallBtn" class="primary-btn hidden">退出并安装</button>
        </div>
      </div>
    </div>
  `;
  document.body.appendChild(backdrop);

  const subtitleEl = backdrop.querySelector('#updaterSubtitle');
  const statusEl = backdrop.querySelector('#updaterStatus');
  const progressWrap = backdrop.querySelector('#updaterProgressWrap');
  const progressFill = backdrop.querySelector('#updaterProgressFill');
  const progressText = backdrop.querySelector('#updaterProgressText');
  const notesEl = backdrop.querySelector('#updaterNotes');
  const notesSection = backdrop.querySelector('#updaterNotesSection');
  const recheckBtn = backdrop.querySelector('#updaterRecheckBtn');
  const downloadBtn = backdrop.querySelector('#updaterDownloadBtn');
  const installBtn = backdrop.querySelector('#updaterInstallBtn');
  const closeBtn = backdrop.querySelector('#updaterCloseBtn');

  let latestInfo = null;
  let downloaded = null;
  let busy = false;

  listen('update-progress', (event) => {
    const p = event.payload || {};
    const pct = Math.max(0, Math.min(100, Number(p.percent || 0)));
    progressWrap.classList.remove('hidden');
    progressFill.style.width = `${pct}%`;
    if (p.phase === 'metadata') {
      progressText.textContent = '正在校验更新元数据...';
    } else if (p.phase === 'verified') {
      progressText.textContent = '100% · SHA-256 校验通过';
    } else {
      const mb = (n) => `${(Number(n || 0) / (1024 * 1024)).toFixed(1)} MB`;
      progressText.textContent = `${pct}% (${mb(p.current)} / ${mb(p.total)})`;
    }
  });

  function setBusy(flag) {
    busy = flag;
    recheckBtn.disabled = flag;
    downloadBtn.disabled = flag;
    installBtn.disabled = flag;
  }

  async function runCheck() {
    if (busy) return;
    setBusy(true);
    downloaded = null;
    latestInfo = null;
    progressWrap.classList.add('hidden');
    downloadBtn.classList.add('hidden');
    installBtn.classList.add('hidden');
    notesSection.classList.add('hidden');
    statusEl.className = 'updater-status';
    statusEl.textContent = '正在连接更新服务器检查新版本...';

    try {
      const info = await invoke('check_update');
      latestInfo = info;
      const plat = info.platform ? ` · ${info.platform}/${info.arch}` : '';
      subtitleEl.textContent = `当前版本 v${info.current_version}${plat}`;
      if (info.notes) {
        notesEl.textContent = info.notes;
        if (typeof info.notes_html === 'string') notesEl.innerHTML = info.notes_html;
        notesSection.classList.remove('hidden');
      }
      if (info.status === 'available') {
        statusEl.className = 'updater-status updater-ok';
        statusEl.innerHTML = `发现新版本 <strong>v${escapeText(info.latest_version)}</strong>${info.supported ? '' : '（当前平台暂无可用安装包）'}`;
        if (info.supported) {
          downloadBtn.classList.remove('hidden');
        }
      } else if (info.status === 'up-to-date') {
        statusEl.className = 'updater-status updater-ok';
        statusEl.textContent = `当前已是最新版本（v${info.current_version}）。`;
      } else {
        statusEl.textContent = '更新服务器尚未发布正式版本。';
      }
    } catch (err) {
      statusEl.className = 'updater-status updater-err';
      statusEl.textContent = `检查更新失败：${err}`;
    } finally {
      setBusy(false);
    }
  }

  downloadBtn.addEventListener('click', async () => {
    if (busy || !latestInfo?.latest_version) return;
    setBusy(true);
    progressWrap.classList.remove('hidden');
    progressFill.style.width = '0%';
    progressText.textContent = '准备下载...';
    statusEl.className = 'updater-status';
    statusEl.textContent = `正在下载 v${latestInfo.latest_version} 并校验 SHA-256...`;
    try {
      const res = await invoke('download_update', { version: latestInfo.latest_version });
      downloaded = res;
      progressFill.style.width = '100%';
      progressText.textContent = res.cached ? '100% · 已命中本地校验缓存' : '100% · 下载并校验完成';
      statusEl.className = 'updater-status updater-ok';
      statusEl.textContent = `安装包已就绪（SHA-256 校验通过），点击“退出并安装”开始升级。`;
      downloadBtn.classList.add('hidden');
      installBtn.classList.remove('hidden');
    } catch (err) {
      statusEl.className = 'updater-status updater-err';
      statusEl.textContent = `下载失败：${err}`;
    } finally {
      setBusy(false);
    }
  });

  installBtn.addEventListener('click', async () => {
    if (busy || !downloaded) return;
    setBusy(true);
    statusEl.className = 'updater-status';
    statusEl.textContent = '正在执行安装前校验并启动安装程序...';
    try {
      await invoke('install_update', {
        version: downloaded.version,
        installerPath: downloaded.installer_path,
      });
    } catch (err) {
      statusEl.className = 'updater-status updater-err';
      statusEl.textContent = `启动安装失败：${err}`;
      setBusy(false);
    }
  });

  triggerBtn.addEventListener('click', () => {
    backdrop.classList.remove('hidden');
    runCheck();
  });
  recheckBtn.addEventListener('click', runCheck);
  closeBtn.addEventListener('click', () => {
    if (!busy) backdrop.classList.add('hidden');
  });
  backdrop.addEventListener('click', (e) => {
    if (e.target === backdrop && !busy) backdrop.classList.add('hidden');
  });
}
