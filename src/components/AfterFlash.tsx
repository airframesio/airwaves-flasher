import { version } from '../../package.json';
import { useState } from 'react';
import { invoke, isTauri } from '@tauri-apps/api/core';
import { useFlasher } from '../store';
import { openExternal, platform } from '../lib/api';
import { isValidHostname } from '../lib/format';

export function Discover() {
  const [hosts, setHosts] = useState<string[]>([]);
  const [message, setMessage] = useState('');
  const [busy, setBusy] = useState(false);
  const expected = useFlasher(s => s.customization.enabled && !s.flashWarning ? s.customization.hostname.toLowerCase() : '');
  async function search() {
    setBusy(true); setMessage('Listening for Airwaves OS on this network…'); setHosts([]);
    try {
      const results = isTauri() ? await invoke<string[]>('discover_receivers') : ['airwaves-demo.local'];
      const valid = results.filter(host => host.endsWith('.local') && isValidHostname(host.slice(0,-6)));
      setHosts(valid);
      setMessage(valid.length ? 'Choose your receiver by hostname. More than one may be online.' :
        'No receivers found. Wait for boot, check the network, or look up the IP address in your router.');
    } catch { setMessage('Discovery unavailable. Check local network permissions or use your router’s client list.'); }
    finally { setBusy(false); }
  }
  return <div className="utility">
    <button className="btn btn--ghost" disabled={busy} onClick={search}>{busy ? 'Searching…' : 'Find receivers on this network'}</button>
    <p role="status">{message}</p>
    {hosts.map(host => <div className="toolrow" key={host}>
      <strong>{host}{host === expected+'.local' ? ' · hostname matches' : ''}</strong>
      <button className="linkbtn" onClick={() => openExternal('http://'+host+'/')}>Open dashboard ↗</button>
    </div>)}
  </div>;
}

export function Diagnostics() {
  const { source, drive, progress, logs, flashError, flashWarning, settings, goto, chooseDrive } = useFlasher();
  const [message, setMessage] = useState('');
  // Never serialize source paths, hostnames, device identifiers, logs or settings.
  const report = {
    schema: 1, platform, version, time: new Date().toISOString(),
    source: source?.kind, compression: source?.kind === 'local' ? source.file.compression : source?.image.compression,
    osVersion: source?.kind === 'catalog' && /^\d+\.\d+\.\d+$/.test(source.image.osVersion) ? source.image.osVersion : undefined,
    capacity: drive?.sizeBytes, bytesProcessed: progress?.bytesProcessed, phase: progress?.phase,
    stages: logs.map(l => l.split(':')[0]).filter(l => /^(Preparing|Checking|Downloading|Writing|Verifying|Configuring|Finalizing|Done|Cancelled|Error)$/.test(l)),
    readbackRequested: settings.verifyAfterWrite, error: !!flashError, warning: !!flashWarning,
  };
  async function save() {
    try {
      if (isTauri()) {
        if (!await invoke<boolean>('export_diagnostics', {report})) return;
      } else {
        const a = document.createElement('a');
        a.href = URL.createObjectURL(new Blob([JSON.stringify(report,null,2)], {type:'application/json'}));
        a.download = 'flasher-diagnostics.json'; a.click(); setTimeout(() => URL.revokeObjectURL(a.href),1000);
      }
      setMessage('Diagnostic report saved.');
    } catch { setMessage('Choose a new filename in a writable folder.'); }
  }
  return <>
    {flashError && <div className="utility">
      <p>{/checksum|signature|authenticate/i.test(flashError) ? 'Refresh the catalog or check the original file with its publisher.' :
        /space|larger/i.test(flashError) ? 'Select a larger card that fits the expanded image.' :
        /download/i.test(flashError) ? 'Check your connection and retry. Cached partial downloads resume when supported.' :
        'Reconnect the drive and check its capacity. If the write was interrupted, reflash before booting.'}</p>
      <button className="btn btn--ghost" onClick={() => { chooseDrive(null); goto('storage'); }}>Choose a drive and retry</button>
    </div>}
    <details className="utility">
      <summary>Diagnostics &amp; export</summary>
      <p>This report excludes paths, logs, drive identifiers, network names and first-boot settings.</p>
      <pre>{JSON.stringify(report,null,2)}</pre>
      <button className="btn btn--ghost" onClick={save}>Save diagnostic report</button>
      <p role="status">{message}</p>
    </details>
  </>;
}
