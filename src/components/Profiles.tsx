import { useState } from 'react';
import { invoke, isTauri } from '@tauri-apps/api/core';
import { useFlasher } from '../store';
import { defaultCustomization, type Customization } from '../types';
import { isValidHostname, isValidSshKey } from '../lib/format';

const KEY = 'airwaves-flasher.profiles.v1';
type Profile = { name: string; settings: Omit<Customization, 'wifi'>; ssid: string };

// Whitelist every persisted field. Neither current nor future credentials
// belong in localStorage. The recovery file is a separate explicit export.
function profile(name: string, c: Customization): Profile {
  return { name, ssid: c.wifiEnabled ? c.wifi.ssid : '', settings: {
    enabled: true, hostname: c.hostname, timezone: c.timezone, channel: c.channel,
    wifiEnabled: c.wifiEnabled, sshEnabled: c.sshEnabled,
    sshKeys: c.sshEnabled ? c.sshKeys.filter(isValidSshKey) : [],
  } };
}
function load(): Profile[] {
  try {
    const rows: Profile[] = JSON.parse(localStorage.getItem(KEY) ?? '[]');
    return rows.map(({name, settings, ssid}) =>
      profile(name, {...settings, wifi: {ssid, psk: ''}}));
  } catch { return []; }
}

export function Profiles({onApply}: {onApply: (keys: string[]) => void}) {
  const { customization: c, setCustomization, chooseUpdateChannel } = useFlasher();
  const [profiles, setProfiles] = useState(load);
  const [name, setName] = useState('');
  const [message, setMessage] = useState('');
  const [includePassword, setIncludePassword] = useState(false);
  const valid = !c.hostname || isValidHostname(c.hostname);
  function save(next: Profile[], note: string) {
    try {
      localStorage.setItem(KEY, JSON.stringify(next));
      setProfiles(next); setMessage(note); setName('');
    } catch { setMessage('Could not save profiles on this computer.'); }
  }
  async function recovery() {
    try {
      const config = {...c, wifi: {...c.wifi, psk: includePassword ? c.wifi.psk : ''}};
      const saved = await invoke<boolean>('export_recovery', {config});
      if (saved) setMessage('Recovery ZIP saved. Extract it to the AWCFG partition while the receiver is off. Back up the current settings first.');
    } catch { setMessage('Choose a new filename in a writable folder. Existing files are protected.'); }
  }
  return (
    <details className="utility">
      <summary>Saved profiles &amp; first-boot recovery</summary>
      <p>Reuse settings on this computer. Saved profiles include network names and public SSH keys. Enter the Wi-Fi password for each write and choose a unique hostname.</p>
      {profiles.map(p => (
        <div className="toolrow" key={p.name}>
          <strong>{p.name}</strong>
          <button className="linkbtn" onClick={() => {
            setCustomization({...defaultCustomization(), ...p.settings, wifi: {ssid: p.ssid, psk: ''}});
            if (p.settings.channel) chooseUpdateChannel(p.settings.channel);
            onApply(p.settings.sshKeys); setIncludePassword(false);
            setMessage(p.settings.wifiEnabled ? 'Profile loaded. Re-enter your Wi-Fi password below.' : 'Profile loaded.');
          }}>Load</button>
          <button className="linkbtn" onClick={() => save(profiles.filter(q => q !== p), 'Profile removed.')}>Remove</button>
        </div>
      ))}
      <div className="toolrow">
        <input className="input" aria-label="Profile name" placeholder="Profile name" maxLength={60} value={name}
          onChange={e => setName(e.target.value)} />
        <button className="btn btn--ghost" disabled={!valid || !name.trim() || profiles.some(p => p.name === name.trim())}
          onClick={() => save([...profiles, profile(name.trim(), c)], 'Saved without passwords.')}>Save profile</button>
      </div>
      {isTauri() && <>
        <p>For an existing receiver, export the settings below and the one-time apply.conf trigger. Extract both to AWCFG before rebooting. Back up the current configuration first.</p>
        {c.wifiEnabled && c.wifi.psk && <label><input type="checkbox" checked={includePassword} onChange={e => setIncludePassword(e.target.checked)} /> Include Wi-Fi password in plain text. Keep the ZIP private.</label>}
        <button className="btn btn--ghost" disabled={!valid || (c.wifiEnabled && !!c.wifi.psk && !includePassword)} onClick={recovery}>Export recovery ZIP</button>
      </>}
      <p role="status">{message}</p>
    </details>
  );
}
