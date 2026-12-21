import { invoke, isTauri } from '@tauri-apps/api/core';
import { useEffect, useState } from 'react';
import { useFlasher } from '../store';
import { openExternal } from '../lib/api';
import { version } from '../../package.json';

type Update = { current: string; version: string | null; installable: boolean };
let startup: Promise<Update> | undefined;
const check = () => isTauri() ? invoke<Update>('check_update') :
  Promise.resolve({current: version, version: null, installable: false});

export function Updates({compact = false}: {compact?: boolean}) {
  const {settings, updateSettings} = useFlasher();
  const [info, setInfo] = useState<Update>();
  const [status, setStatus] = useState('');
  const [busy, setBusy] = useState(false);
  const step = useFlasher(s => s.step);

  useEffect(() => {
    if (!settings.checkUpdates) return;
    let alive = true;
    (startup ??= check()).then(i => { if (alive) setInfo(i); }).catch(() => {
      startup = undefined;
      if (alive) setStatus('Could not check for updates. Try again when online.');
    });
    return () => { alive = false; };
  }, [settings.checkUpdates]);

  async function refresh() {
    setBusy(true); setStatus('Checking…');
    try {
      const result = await (startup = check());
      setInfo(result); setStatus(result.version ? '' : 'No newer public release found.');
    } catch { startup = undefined; setStatus('Could not check for updates. Try again when online.'); }
    finally { setBusy(false); }
  }
  async function install() {
    if (!info?.version || !info.installable || step !== 'image') return;
    setBusy(true); setStatus('Downloading and verifying the update…');
    try { await invoke('install_update', { version: info.version }); }
    catch { setStatus('The update could not be installed. Check the release or retry.'); }
    finally { setBusy(false); }
  }
  if (compact) return info?.version && settings.checkUpdates ?
    <button className="linkbtn" onClick={() => openExternal('https://flasher.airwavesos.com/')}>Flasher {info.version} available ↗</button> : null;
  return <section className="utility" aria-label="Desktop updates">
    <div className="toolrow">
      <strong>Flasher {version}</strong>
      <button className="linkbtn" disabled={busy} onClick={refresh}>Check for updates</button>
    </div>
    <label><input type="checkbox" checked={settings.checkUpdates}
      onChange={e => updateSettings({checkUpdates:e.target.checked})} /> Automatically check on startup</label>
    {info?.version && <div className="toolrow">
      <span>Version {info.version} available</span>
      {info.installable && step === 'image' ?
        <button disabled={busy} className="btn btn--primary" onClick={install}>Update and restart</button> :
        <button className="linkbtn" onClick={() => openExternal('https://flasher.airwavesos.com/')}>View downloads ↗</button>}
    </div>}
    <p role="status">{status}</p>
  </section>;
}
