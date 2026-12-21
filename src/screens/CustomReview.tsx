import { FileCheck2, HardDrive, ShieldCheck } from 'lucide-react';
import { formatBytes } from '../lib/format';
import { useFlasher } from '../store';

export function CustomReview() {
  const { source, drive, settings, updateSettings } = useFlasher();
  if (source?.kind !== 'local' || !drive) return null;
  const { file } = source;

  return (
    <div className="stage__inner">
      <div className="stage__head">
        <span className="kicker">Step 3 — Review</span>
        <h1 className="stage__title">Check the image and drive</h1>
        <p className="stage__lede">
          Flasher writes the image as supplied. It won’t add Airwaves OS settings or change its partitions.
        </p>
      </div>
      <div className="review-pair">
        <div>
          <span className="kicker"><FileCheck2 size={16} /> Custom image</span>
          <strong className="image-name">{file.name}</strong>
          {file.archiveEntry && <span className="image-name">Inside ZIP · {file.archiveEntry}</span>}
          <span>{file.extractSize ? formatBytes(file.extractSize) + ' expanded' : 'Expanded size checked before erasing'}</span>
        </div>
        <div>
          <span className="kicker"><HardDrive size={16} /> Drive to erase</span>
          <strong className="image-name">{drive.description || drive.device}</strong>
          <span>{drive.device} · {formatBytes(drive.sizeBytes)}</span>
        </div>
      </div>
      <div className="banner banner--info">
        <ShieldCheck size={20} />
        <div className="image-name">
          {file.expectedSha256 ? (
            <>Flasher will compare the file with this SHA-256 before erasing.
              <div className="mono">{file.expectedSha256}</div></>
          ) : 'No publisher checksum was supplied. Only write an image from a source you trust.'}
        </div>
      </div>
      <div className="switchrow">
        <div className="switchrow__text">
          <strong>Verify after writing</strong>
          <p>Read the drive back and compare it with the expanded image.</p>
        </div>
        <button className={settings.verifyAfterWrite ? 'switch is-on' : 'switch'}
          aria-label="Verify after writing" role="switch" aria-checked={settings.verifyAfterWrite}
          onClick={() => updateSettings({ verifyAfterWrite: !settings.verifyAfterWrite })} />
      </div>
    </div>
  );
}
