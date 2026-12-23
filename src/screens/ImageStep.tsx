import { useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  Check,
  Cpu,
  ChevronLeft,
  ExternalLink,
  FileUp,
  FolderOpen,
  RotateCw,
  Search,
} from 'lucide-react';
import { useFlasher } from '../store';
import { validSource, type Channel, type CatalogDevice, type CatalogImage, type LocalImage } from '../types';
import { Updates } from '../components/Updates';
import { Select } from '../components/Select';
import { VendorBadge } from '../components/VendorBadge';
import { BoardThumb } from '../components/BoardThumb';
import { formatBytes, formatDate } from '../lib/format';
import { channelImages } from '../lib/channels';
import { openExternal, pickLocalImage } from '../lib/api';
import { armbianDevices } from '../data/armbianBoards';

const CHANNELS: Channel[] = ['stable', 'beta', 'dev'];
const MAX_RESULTS = 60;

function mergeDevices(base: CatalogDevice[], over: CatalogDevice[]): CatalogDevice[] {
  const map = new Map(base.map((d) => [d.id, d]));
  for (const d of over) map.set(d.id, { ...(map.get(d.id) ?? d), ...d });
  return [...map.values()];
}

interface VendorInfo {
  name: string;
  total: number;
  available: number;
}

export function ImageStep() {
  const { catalog, catalogLoading, catalogError, source, loadCatalog, chooseImage, chooseLocal,
    releaseChannel: channel, setReleaseChannel: setChannel } = useFlasher();
  const [vendor, setVendor] = useState<string | null>(null);
  const [board, setBoard] = useState<string | null>(
    source?.kind === 'catalog' ? source.image.device : null,
  );
  const [query, setQuery] = useState('');
  const [localMode, setLocalMode] = useState(source?.kind === 'local');
  const [busyLocal, setBusyLocal] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);

  function switchSource(local: boolean) {
    if (localMode === local || busyLocal) return;
    setBoard(null);
    setLocalMode(local);
    setLocalError(null);
    useFlasher.getState().clearSource();
  }

  const allDevices = useMemo(
    () => mergeDevices(armbianDevices, catalog?.devices ?? []),
    [catalog],
  );

  const imagesFor = useMemo(() => {
    return (deviceId: string, ch: Channel, keep?: string): CatalogImage[] => {
      return catalog ? channelImages(catalog.images, deviceId, ch, keep) : [];
    };
  }, [catalog]);

  const hasImage = (id: string) => imagesFor(id, channel).length > 0;

  const availableBoards = useMemo(
    () => allDevices.filter((d) => hasImage(d.id)),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [allDevices, channel, catalog],
  );

  const vendors = useMemo(() => {
    const m = new Map<string, VendorInfo>();
    for (const d of allDevices) {
      const v = d.vendor || 'Other';
      const e = m.get(v) ?? { name: v, total: 0, available: 0 };
      e.total += 1;
      if (hasImage(d.id)) e.available += 1;
      m.set(v, e);
    }
    return [...m.values()].sort(
      (a, b) => b.available - a.available || b.total - a.total || a.name.localeCompare(b.name),
    );
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [allDevices, channel, catalog]);

  // Refresh the selected metadata, but never silently switch versions or
  // builds if an image is withdrawn. Switching channels is an explicit choice:
  // it selects the channel's newest image and its update channel.
  const shownChannel = useRef(channel);
  useEffect(() => {
    const switched = shownChannel.current !== channel;
    shownChannel.current = channel;
    if (!board || !catalog || source?.kind !== 'catalog') return;
    const versions = imagesFor(board, channel, switched ? undefined : source.image.id);
    const selected = switched ? versions[0] : versions.find((image) => image.id === source.image.id);
    if (!selected) {
      setBoard(null);
      useFlasher.getState().clearSource();
    } else if (switched || selected !== source.image) {
      chooseImage(selected, channel);
    }
  }, [channel, board, catalog, source, imagesFor, chooseImage]);

  const localFile = source?.kind === 'local' ? source.file : null;
  const selectedImage = source?.kind === 'catalog' ? source.image : null;
  const versions = board ? imagesFor(board, channel, selectedImage?.id) : [];
  const q = query.trim().toLowerCase();

  const searchResults = useMemo(() => {
    if (!q) return [];
    const matched = allDevices.filter(
      (d) =>
        d.name.toLowerCase().includes(q) ||
        d.id.toLowerCase().includes(q) ||
        (d.vendor ?? '').toLowerCase().includes(q),
    );
    const avail = matched.filter((d) => hasImage(d.id));
    const rest = matched.filter((d) => !hasImage(d.id));
    return [...avail, ...rest].slice(0, MAX_RESULTS);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [allDevices, q, channel, catalog]);

  function selectBoard(deviceId: string) {
    const vs = imagesFor(deviceId, channel);
    if (vs.length === 0) return;
    setBoard(deviceId);
    chooseImage(vs[0], channel);
  }

  async function browse() {
    setBusyLocal(true);
    setLocalError(null);
    try {
      const f = await pickLocalImage();
      if (f) {
        setBoard(null);
        setLocalMode(true);
        chooseLocal(f);
      }
    } catch (e) {
      setLocalMode(true);
      setBoard(null);
      useFlasher.getState().clearSource();
      setLocalError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusyLocal(false);
    }
  }

  return (
    <div className="stage__inner">
      <div className="stage__head">
        <div className="toolrow"><span className="kicker">Step 1 — Image source</span><Updates compact /></div>
        <h1 className="stage__title">Choose an image</h1>
      </div>

      <div className="source-options" role="group" aria-label="Image source">
        <button className={'selectcard' + (localMode ? '' : ' is-selected')}
          aria-pressed={!localMode} disabled={busyLocal} onClick={() => switchSource(false)}>
          <span className="selectcard__icon"><Cpu size={22} /></span>
          <span className="selectcard__body">
            <span className="selectcard__title">Airwaves OS releases</span>
            <span className="selectcard__desc">Choose a board and version</span>
          </span>
        </button>
        <button className={'selectcard' + (localMode ? ' is-selected' : '')}
          aria-pressed={localMode} disabled={busyLocal} onClick={() => switchSource(true)}>
          <span className="selectcard__icon"><FileUp size={22} /></span>
          <span className="selectcard__body">
            <span className="selectcard__title">Custom image</span>
            <span className="selectcard__desc">Write a file from this computer</span>
          </span>
        </button>
      </div>
      {localMode ? (
        <>
          {localError && <div role="alert" className="banner banner--warn"><AlertTriangle size={18} />{localError}</div>}
          {localFile ? (
            <LocalCard file={localFile} busy={busyLocal} onClick={browse} />
          ) : (
            <div className="local-pick">
              <button className="btn btn--primary" disabled={busyLocal} onClick={browse}>
                <FolderOpen size={17} /> {busyLocal ? 'Checking file…' : 'Choose image file'}
              </button>
              <p>Choose an IMG, RAW or ISO disk image. XZ, GZ, ZST and ZIP compression are supported. A ZIP must contain one disk image.</p>
              <p>Use a trusted image built for your hardware. Flasher can check the file and the write, but can’t guarantee it will boot.</p>
            </div>
          )}
        </>
      ) : <>
      <div className="toolbar">
        <div className="segmented" role="tablist" aria-label="Release channel">
          {CHANNELS.map((c) => (
            <button key={c} className={channel === c ? 'is-active' : ''} onClick={() => setChannel(c)}>
              {c}
            </button>
          ))}
        </div>
        {hasImage('liveusb-x86') ?
          <button className="linkbtn" onClick={() => { setVendor(null); setQuery(''); selectBoard('liveusb-x86'); }}>Choose x86 Live USB installer</button>
          : <span className="section__hint">Start with stable for everyday use</span>}
      </div>

      <div className="searchbar">
        <Search size={15} />
        <input
          className="searchbar__input"
          placeholder={`Search ${allDevices.length} boards or manufacturers…`}
          value={query}
          spellCheck={false}
          onChange={(e) => setQuery(e.target.value)}
        />
        {query && (
          <button className="iconbtn" onClick={() => setQuery('')} title="Clear">
            ✕
          </button>
        )}
      </div>

      {catalogLoading && (
        <div className="center-load">
          <span className="spinner" /> Fetching catalog…
        </div>
      )}

      {catalogError && !catalogLoading && (
        <div className="banner banner--warn">
          <AlertTriangle size={18} />
          <div>
            <strong>Couldn’t load the online catalog.</strong>
            <div style={{ marginTop: 4, color: 'var(--cream-dim)' }}>{catalogError}</div>
            <div style={{ marginTop: 8, display: 'flex', gap: '0.6rem' }}>
              <button className="btn btn--ghost btn--small" onClick={() => loadCatalog(true)}>
                <RotateCw size={13} /> Retry
              </button>
              <button className="btn btn--ghost btn--small" onClick={() => switchSource(true)}>
                <FolderOpen size={13} /> Custom image
              </button>
            </div>
          </div>
        </div>
      )}

      {catalog && !catalogLoading && (
        <>
          {catalog.source === 'catalog-only' && (
            <div className="banner banner--warn" role="status">
              <AlertTriangle size={18} />
              Couldn’t check GitHub for new images. The published catalog may be out of date.
            </div>
          )}
          {!availableBoards.length && !localFile && (
            <div className="banner" role="status">
              No images are available on {channel}. Choose another channel or use a local file.
            </div>
          )}
          {q ? (
            // ---- search results across all boards ----
            <Section title={`${searchResults.length} match${searchResults.length === 1 ? '' : 'es'}`}>
              {searchResults.length === 0 ? (
                <Empty query={query} channel={channel} />
              ) : (
                <div className="cardgrid">
                  {searchResults.map((d) => (
                    <BoardCard
                      key={d.id}
                      dev={d}
                      versions={imagesFor(d.id, channel)}
                      channel={channel}
                      selected={board === d.id && !localFile}
                      onSelect={() => selectBoard(d.id)}
                    />
                  ))}
                </div>
              )}
            </Section>
          ) : vendor ? (
            // ---- one manufacturer's boards ----
            <>
              <button className="backlink" onClick={() => setVendor(null)}>
                <ChevronLeft size={15} /> All manufacturers
              </button>
              <Section title={vendor}>
                <div className="cardgrid">
                  {allDevices
                    .filter((d) => (d.vendor || 'Other') === vendor)
                    .map((d) => (
                      <BoardCard
                        key={d.id}
                        dev={d}
                        versions={imagesFor(d.id, channel)}
                        channel={channel}
                        selected={board === d.id && !localFile}
                        onSelect={() => selectBoard(d.id)}
                      />
                    ))}
                </div>
              </Section>
            </>
          ) : (
            <>
              {availableBoards.length > 0 && (
                <Section title="Ready to flash" hint="Published Airwaves OS images">
                  <div className="cardgrid">
                    {availableBoards.map((d) => (
                      <BoardCard
                        key={d.id}
                        dev={d}
                        versions={imagesFor(d.id, channel)}
                        channel={channel}
                        selected={board === d.id && !localFile}
                        onSelect={() => selectBoard(d.id)}
                      />
                    ))}
                  </div>
                </Section>
              )}

              <Section title="Browse by manufacturer" hint={`${vendors.length} manufacturers`}>
                <div className="vendorgrid">
                  {vendors.map((v) => (
                    <button key={v.name} className="vendorcard" onClick={() => setVendor(v.name)}>
                      <VendorBadge vendor={v.name} />
                      <span className="vendorcard__body">
                        <span className="vendorcard__name">{v.name}</span>
                        <span className="vendorcard__meta">
                          {v.total} board{v.total === 1 ? '' : 's'}
                          {v.available > 0 && <span className="tag tag--ok">{v.available} ready</span>}
                        </span>
                      </span>
                    </button>
                  ))}
                </div>
              </Section>
            </>
          )}

          {board && !localFile && versions.length > 0 && selectedImage && (
            <VersionPanel
              boardId={board}
              boardName={allDevices.find((d) => d.id === board)?.name ?? board}
              boardIcon={allDevices.find((d) => d.id === board)?.icon ?? 'sbc'}
              channel={channel}
              versions={versions}
              selected={selectedImage}
              onSelect={(img) => chooseImage(img, channel)}
            />
          )}
        </>
      )}
      </>}
    </div>
  );
}

function Section({ title, hint, children }: { title: string; hint?: string; children: React.ReactNode }) {
  return (
    <section className="section">
      <div className="section__head">
        <h2 className="section__title">{title}</h2>
        {hint && <span className="section__hint">{hint}</span>}
      </div>
      {children}
    </section>
  );
}

function BoardCard({
  dev,
  versions,
  channel,
  selected,
  onSelect,
}: {
  dev: CatalogDevice;
  versions: CatalogImage[];
  channel: Channel;
  selected: boolean;
  onSelect: () => void;
}) {
  const disabled = versions.length === 0;
  const tier = dev.tags.find((t) => ['community', 'legacy', 'wip', 'tv-box'].includes(t));
  return (
    <button
      className={`selectcard ${selected ? 'is-selected' : ''} ${disabled ? 'is-disabled' : ''}`}
      disabled={disabled}
      onClick={onSelect}
      title={disabled ? `No ${channel} image for this board yet` : undefined}
    >
      <span className="selectcard__check">
        <Check size={20} />
      </span>
      <BoardThumb id={dev.id} icon={dev.icon} />
      <span className="selectcard__body">
        <span className="selectcard__title">
          {dev.name}
          {dev.tags.includes('popular') && <span className="chip">Popular</span>}
        </span>
        <span className="selectcard__desc">{dev.description}</span>
        <span className="selectcard__meta">
          {versions.length > 0 ? (
            <>
              <span>latest v{versions[0].osVersion}</span>
              <span>·</span>
              <span>
                {versions.length} version{versions.length > 1 ? 's' : ''}
              </span>
            </>
          ) : (
            <>
              {dev.arch && <span>{dev.arch}</span>}
              {tier && (
                <>
                  {dev.arch && <span>·</span>}
                  <span>{tier}</span>
                </>
              )}
              <span>·</span>
              <span style={{ color: 'var(--muted)' }}>no {channel} image</span>
            </>
          )}
        </span>
      </span>
    </button>
  );
}

function LocalCard({ file, busy, onClick }: { file: LocalImage; busy: boolean; onClick: () => void }) {
  const { source, chooseLocal } = useFlasher();
  const valid = validSource(source);
  return (
    <>
      <button className="selectcard is-selected" style={{ width: '100%', marginBottom: '1rem' }} disabled={busy} onClick={onClick}>
        <span className="selectcard__icon"><FileUp size={22} /></span>
        <span className="selectcard__body">
          <span className="selectcard__title image-name">{file.name}</span>
          {file.archiveEntry && <span className="selectcard__desc image-name">Inside ZIP · {file.archiveEntry}</span>}
          <span className="selectcard__meta">
            <span>{formatBytes(file.size)}</span>
            <span>· {file.compression === 'none' ? 'Uncompressed' : file.compression.toUpperCase()}</span>
            {file.compression !== 'none' && <span>· {file.extractSize ? formatBytes(file.extractSize) + ' expanded' : 'Size checked before erasing'}</span>}
          </span>
        </span>
        <span className="linkbtn">Change file</span>
      </button>
      <div className="field">
        <label className="field__label" htmlFor="sha256">File SHA-256 (optional)</label>
        <input id="sha256" className="input mono" spellCheck={false} autoComplete="off"
          value={file.expectedSha256 ?? ''} aria-invalid={!valid} aria-describedby="sha-hint"
          placeholder="Paste the 64-character checksum from the publisher"
          onChange={(e) => chooseLocal({ ...file, expectedSha256: e.target.value.trim() || undefined })} />
        <p id="sha-hint" className={'field__hint' + (valid ? '' : ' is-error')}>
          {valid ? 'Use the checksum for the selected file, including any compression. A mismatch stops the write.'
            : 'Enter 64 hexadecimal characters or clear this field to continue.'}
        </p>
      </div>
      <div className="switchrow">
        <div className="switchrow__text">
          <strong>This file is an Airwaves OS image</strong>
          <p>Enable only for a trusted Airwaves OS build to access first-boot settings. Leave off to write other images unchanged.</p>
        </div>
        <button role="switch" aria-checked={!!file.airwavesOs} aria-label="This file is an Airwaves OS image"
          className={file.airwavesOs ? 'switch is-on' : 'switch'}
          onClick={() => chooseLocal({ ...file, airwavesOs: !file.airwavesOs })} />
      </div>
    </>
  );
}

function Empty({ query, channel }: { query: string; channel: Channel }) {
  return (
    <div className="empty">
      <Search size={42} strokeWidth={1.2} />
      <div className="empty__title">No board matches “{query}”</div>
      <p>Try another name, switch channel (currently {channel}), or use a local image file.</p>
    </div>
  );
}

function VersionPanel({
  boardId,
  boardName,
  boardIcon,
  channel,
  versions,
  selected,
  onSelect,
}: {
  boardId: string;
  boardName: string;
  boardIcon: string;
  channel: Channel;
  versions: CatalogImage[];
  selected: CatalogImage;
  onSelect: (img: CatalogImage) => void;
}) {
  return (
    <div className="versionpanel">
      <div className="versionpanel__head">
        <span className="versionpanel__id">
          <BoardThumb id={boardId} icon={boardIcon} size="sm" />
          <span className="kicker">Selected — {boardName}</span>
        </span>
        <span className="chip">{channel}</span>
      </div>
      <div className="versionpanel__body">
        <div className="field" style={{ margin: 0, minWidth: 260 }}>
          <label className="field__label" htmlFor="version">
            Version
          </label>
          <Select
            id="version"
            ariaLabel="Version"
            value={selected.id}
            options={versions.map((v, i) => ({
              value: v.id,
              label: `v${v.osVersion}${v.codename ? ` (${v.codename})` : ''}${
                v.channel !== channel ? ` · ${v.channel}` : ''
              }${i === 0 ? ' — latest' : ''}`,
            }))}
            onChange={(id) => {
              const img = versions.find((v) => v.id === id);
              if (img) onSelect(img);
            }}
          />
        </div>
        <div className="versionpanel__meta mono">
          <span>{formatBytes(selected.downloadSize)} download</span>
          {selected.downloadSha256 && <span>· SHA-256 available</span>}
          {selected.released && <span>· released {formatDate(selected.released)}</span>}
        </div>
      </div>
      {selected.device === 'liveusb-x86' && <p className="field__hint">Boot a UEFI PC from USB to try Airwaves OS or install it separately.</p>}
      {selected.url.startsWith('https://github.com/airframesio/airwaves-os/releases/download/') &&
        <p className="field__hint">Flasher will check the publisher’s signature and image checksum before writing.</p>}
      {(selected.notes || selected.notesUrl) && (
        <div className="versionpanel__notes">
          {selected.notes && <p>{selected.notes}</p>}
          {selected.notesUrl && (
            <button className="linkbtn rowbtn" onClick={() => openExternal(selected.notesUrl!)}>
              What’s new in v{selected.osVersion} <ExternalLink size={12} />
            </button>
          )}
        </div>
      )}
    </div>
  );
}
