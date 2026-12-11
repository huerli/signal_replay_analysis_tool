export function bindEndpointDialog({ invoke, getEndpoints, getSelectedKey, apply }) {
  const byId = id => document.getElementById(id);
  const dialog = byId('endpointDialog');
  const form = byId('endpointForm');
  const saved = byId('endpointSaved');
  const remove = byId('endpointDelete');
  const error = byId('endpointError');
  const fields = Object.fromEntries(['key', 'name', 'url', 'username', 'password', 'map_subdir'].map(key =>
    [key, byId('endpoint' + key.split('_').map(part => part[0].toUpperCase() + part.slice(1)).join(''))]
  ));
  let originalKey = null;
  let confirmingDelete = false;
  let busy = false;

  function resetDelete() {
    confirmingDelete = false;
    remove.textContent = '删除';
    error.textContent = '';
  }

  function edit(key) {
    const entry = getEndpoints().find(item => item.key === key);
    originalKey = entry?.key ?? null;
    saved.replaceChildren(...getEndpoints().map(item => new Option(item.name + ' · ' + item.key, item.key)));
    if (!entry) saved.add(new Option('新局点（未保存）', ''), 0);
    saved.value = originalKey || '';
    for (const [name, input] of Object.entries(fields)) {
      input.value = name === 'password' ? '' : entry?.[name] || '';
    }
    fields.password.placeholder = entry?.password ? '留空使用已保存密码' : '可选';
    remove.disabled = !entry;
    resetDelete();
  }

  async function persist(command, args, selection) {
    if (busy) return;
    busy = true;
    form.inert = true;
    try {
      const items = await invoke(command, args);
      await apply(items, selection);
      dialog.close();
    } catch (err) {
      resetDelete();
      error.textContent = String(err);
    } finally {
      form.inert = false;
      busy = false;
    }
  }

  byId('endpointConfigBtn').onclick = () => {
    edit(getSelectedKey());
    dialog.showModal();
  };
  dialog.oncancel = event => { if (busy) event.preventDefault(); };
  dialog.onclose = () => { fields.password.value = ''; };
  byId('endpointClose').onclick = byId('endpointCancel').onclick = () => dialog.close();
  saved.onchange = () => edit(saved.value);
  byId('endpointNew').onclick = () => { edit(null); fields.key.focus(); };
  form.oninput = resetDelete;
  form.onsubmit = event => {
    event.preventDefault();
    const endpoint = Object.fromEntries(Object.entries(fields).map(([key, input]) =>
      [key, key === 'password' ? input.value : input.value.trim()]
    ));
    persist('save_endpoint', { originalKey, endpoint }, endpoint.key);
  };
  remove.onclick = () => {
    if (!confirmingDelete) {
      confirmingDelete = true;
      remove.textContent = '确认删除';
      error.textContent = '再次点击确认删除此局点。';
      return;
    }
    persist('delete_endpoint', { key: originalKey }, getSelectedKey());
  };
}
