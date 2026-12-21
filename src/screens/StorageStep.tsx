import { useEffect, useMemo, useState } from 'react';
import {
  AlertTriangle,
  Check,
  HardDrive,
  Lock,
  MemoryStick,
  RotateCw,
  Usb,
  Search,
} from 'lucide-react';
import { useFlasher } from '../store';
import type { DriveInfo } from '../types';
import { listDrives } from '../lib/api';
import { formatBytes } from '../lib/format';

function driveIcon(bus?: string) {
  const b = (bus ?? '').toUpperCase();
  if (b.includes('USB')) return Usb;
  if (b.includes('SD') || b.includes('MMC')) return MemoryStick;
  return HardDrive;
}

function driveWarning(d: DriveInfo, minBytes: number): string | null {
  if (!d.removable || d.system) return 'System disk — protected';
  if (d.readOnly) return 'Read-only';
  if (!Number.isFinite(d.sizeBytes) || d.sizeBytes <= 0) return 'Unknown capacity — reconnect the drive';
  if (d.sizeBytes < minBytes) return `Too small — needs ≥ ${formatBytes(minBytes)}`;
  return null;
}

export function StorageStep() {
  const { drive, source, chooseDrive } = useFlasher();
  const [drives, setDrives] = useState<DriveInfo[]>([]);
  const [scanError, setScanError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);

  const minBytes = useMemo(() => {
    if (source?.kind === 'catalog')
      return Math.max(source.image.minStorageBytes ?? 0, Math.ceil((source.image.extractSize || 0) / 4096) * 4096);
    if (source?.kind === 'local') return Math.ceil((source.file.extractSize ?? 0) / 4096) * 4096;
    return 0;
  }, [source]);

  async function refresh() {
    try {
      const list = await listDrives();
      setScanError(null);
      setDrives(list);
      // A second device can reuse the path of a previously selected drive.
      const sel = useFlasher.getState().drive;
      if (sel && !list.some((d) =>
        d.id === sel.id && d.device === sel.device && d.rawDevice === sel.rawDevice &&
        d.busType === sel.busType && d.description === sel.description &&
        d.sizeBytes === sel.sizeBytes && !driveWarning(d, minBytes)
      )) chooseDrive(null);
    } catch (e) {
      setDrives([]);
      chooseDrive(null);
      setScanError(String(e));
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    refresh();
    const t = setInterval(refresh, 2500);
    return () => clearInterval(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  return (
    <div className="stage__inner">
      <div className="stage__head">
        <span className="kicker">Step 2 — Storage device</span>
        <h1 className="stage__title">Choose where to write</h1>
        <p className="stage__lede">
          {source?.kind === 'local'
            ? (minBytes ? 'Choose a drive with at least ' + formatBytes(minBytes) + ' of storage.' : 'Flasher will check the expanded size before erasing the drive.')
            : 'Insert a 16 GB or larger SD card or USB drive.'}{' '}
          Internal and system disks are hidden for safety.
        </p>
      </div>

      <div className="banner banner--warn">
        <AlertTriangle size={18} />
        <div>
          <strong>Everything on the selected device will be erased.</strong> Double-check the
          name and capacity before you continue.
        </div>
      </div>

      <div
        style={{
          display: 'flex',
          justifyContent: 'flex-end',
          marginBottom: '0.9rem',
        }}
      >
        <button className="btn btn--ghost btn--small" onClick={refresh}>
          <RotateCw size={13} /> Refresh
        </button>
      </div>

      {loading && drives.length === 0 && (
        <div className="center-load">
          <span className="spinner" /> Scanning for drives…
        </div>
      )}

      {scanError && <div className="banner banner--warn" role="alert">Couldn't scan for drives. {scanError}</div>}
      {!loading && !scanError && drives.length === 0 && (
        <div className="empty">
          <Search size={42} strokeWidth={1.2} />
          <div className="empty__title">No removable drives found</div>
          <p>Insert an SD card or USB drive, then press Refresh.</p>
        </div>
      )}

      {drives.length > 0 && (
        <div className="cardgrid">
          {drives.map((d) => {
            const Ico = driveIcon(d.busType);
            const note = driveWarning(d, minBytes);
            const disabled = note !== null;
            const selected = drive?.id === d.id && !disabled;

            return (
              <button
                key={d.id}
                className={`selectcard ${selected ? 'is-selected' : ''} ${
                  disabled ? 'is-disabled' : ''
                }`}
                disabled={disabled}
                onClick={() => chooseDrive(d)}
              >
                <span className="selectcard__check">
                  <Check size={20} />
                </span>
                <span className="selectcard__icon">
                  {disabled ? <Lock size={20} /> : <Ico size={22} strokeWidth={1.6} />}
                </span>
                <span className="selectcard__body">
                  <span className="selectcard__title">{d.description || 'Storage device'}</span>
                  <span className="selectcard__desc mono">{d.device}</span>
                  <span className="selectcard__meta">
                    <span style={{ color: 'var(--cream)' }}>{formatBytes(d.sizeBytes)}</span>
                    {d.busType && (
                      <>
                        <span>·</span>
                        <span>{d.busType}</span>
                      </>
                    )}
                    {d.mountpoints.length > 0 && (
                      <>
                        <span>·</span>
                        <span>{d.mountpoints[0]}</span>
                      </>
                    )}
                    {note && (
                      <>
                        <span>·</span>
                        <span style={{ color: 'var(--ember)' }}>{note}</span>
                      </>
                    )}
                  </span>
                </span>
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}
