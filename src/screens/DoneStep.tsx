import { CheckCircle2, XCircle, RotateCcw, ExternalLink, AlertTriangle } from 'lucide-react';
import { useFlasher } from '../store';
import { openExternal } from '../lib/api';
import { Discover, Diagnostics } from '../components/AfterFlash';
import { isCustom } from '../types';
import { isValidHostname } from '../lib/format';

export function DoneStep() {
  const { flashError, flashWarning, drive, customization, source, logs, reset } = useFlasher();
  const cancelled = useFlasher((s) => s.progress?.phase === 'cancelled');
  const verified = useFlasher((s) => s.settings.verifyAfterWrite);
  const ok = !flashError && !cancelled;

  const live = source?.kind === 'catalog' && source.image.device === 'liveusb-x86';
  const custom = isCustom(source);
  const hostname = customization.hostname;
  const dashboardUrl = customization.enabled && !flashWarning && isValidHostname(hostname)
    ? `http://${hostname}.local`
    : null;
  const deviceName =
    source?.kind === 'catalog' ? source.image.name : source?.file.name;

  return (
    <div className="stage__inner">
      <div className="result">
        <div className={`result__badge ${ok ? 'result__badge--ok' : 'result__badge--err'}`}>
          {ok ? <CheckCircle2 size={48} strokeWidth={1.4} /> : <XCircle size={48} strokeWidth={1.4} />}
        </div>

        <h1 className="result__title">{ok ? (custom ? 'Image written' : 'Ready to boot') : cancelled ? 'Flash cancelled' : 'Flash failed'}</h1>
        <p className="result__msg">
          {ok ? (
            <>
              <span className="image-name">{deviceName}</span> was written{verified ? ' and verified' : ''} on{' '}
              <span className="mono">{drive?.device}</span>.
              {!verified && ' Read-back verification was turned off.'}
            </>
          ) : (
            flashError
          )}
        </p>

        {ok && flashWarning && (
          <div
            className="banner banner--warn"
            style={{ maxWidth: 520, margin: '1.4rem auto 0', textAlign: 'left' }}
          >
            <AlertTriangle size={18} />
            <div>{flashWarning}</div>
          </div>
        )}

        {ok ? (
          <div className="nextsteps">
            <div className="nextsteps__head">Next steps</div>
            <div className="nextstep">
              <span className="nextstep__n">1</span>
              <p>If the drive is still mounted, eject it before removing it.</p>
            </div>
            {custom ? (
              <div className="nextstep">
                <span className="nextstep__n">2</span>
                <p>Follow the image publisher’s boot instructions. No Airwaves OS settings were added.</p>
              </div>
            ) : <>
            <div className="nextstep">
              <span className="nextstep__n">2</span>
              <p>
                {live ? 'Boot the PC from the USB in UEFI mode. Try the live system or choose the installer. Installing erases the selected internal disk.' :
                  'Insert the drive and power on. Allow a few minutes for first boot.'}
              </p>
            </div>
            <div className="nextstep">
              <span className="nextstep__n">3</span>
              <p>
                {dashboardUrl ? (
                  <>Open <code>{dashboardUrl}</code> on the same network to finish setup.</>
                ) : (
                  <>Find the device in your router’s client list. Its default name starts with{' '}
                    <code>airwaves-</code>. Open its IP address in your browser.</>
                )}
              </p>
            </div>
            </>}
          </div>
        ) : (
          logs.length > 0 && (
            <details className="logdrawer" open>
              <summary>Activity log</summary>
              <pre>{logs.join('\n')}</pre>
            </details>
          )
        )}

        {ok && !custom && <Discover />}
        <Diagnostics />
        <div style={{ display: 'flex', gap: '0.6rem', marginTop: '1.8rem' }}>
          <button className="btn btn--primary" onClick={reset}>
            <RotateCcw size={15} /> Flash another
          </button>
          {ok && !custom && (
            <button className="btn btn--ghost" onClick={() => openExternal(dashboardUrl ?? 'https://docs.airframes.io/docs/aros/setup/')}>
              <ExternalLink size={15} /> {dashboardUrl ? 'Open dashboard' : 'Find my receiver'}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
