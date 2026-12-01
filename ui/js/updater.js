// Unified update checker UI for signal_replay_analysis_tool (powered by shared toolbox-updater).
const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);
const listen = (ev, cb) => window.__TAURI__.event.listen(ev, cb);

export function initUpdaterUI() {
  const triggerBtn = document.getElementById('checkUpdateBtn');
  if (!triggerBtn || !window.ToolboxUpdaterDialog) return;

  let progressCallback = null;
  const progressListener = listen('update-progress', (event) => {
    if (progressCallback) progressCallback(event.payload || {});
  }).catch(() => {});

  const updaterDialog = window.ToolboxUpdaterDialog.create({
    appName: '铁路信号进路分析器',
    check: () => invoke('check_update'),
    download: async (version, onProgress) => {
      await progressListener;
      progressCallback = onProgress;
      try {
        return await invoke('download_update', { version });
      } finally {
        progressCallback = null;
      }
    },
    cancel: () => invoke('cancel_update'),
    install: ({ version, installerPath }) =>
      invoke('install_update', { version, installerPath }),
  });

  triggerBtn.addEventListener('click', () => updaterDialog.open());
}
