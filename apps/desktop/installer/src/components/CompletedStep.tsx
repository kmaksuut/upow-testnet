import type { FC } from 'react';
import { DecryptedText } from './ui/DecryptedText';

interface CompletedStepProps {
  appVersion: string;
  installPath: string;
  launchAfterInstall: boolean;
  setLaunchAfterInstall: (val: boolean) => void;
  onFinish: () => void;
}

export const CompletedStep: FC<CompletedStepProps> = ({
  appVersion,
  installPath,
  launchAfterInstall,
  setLaunchAfterInstall,
  onFinish,
}) => {
  return (
    <div className="flex-1 min-h-0 flex flex-col h-full">
      <div className="flex-1 min-h-0 p-6 flex flex-col justify-between">
        <div className="flex items-start gap-4 pt-3">
          <div
            className="w-11 h-11 flex items-center justify-center shrink-0 text-[20px] font-bold"
            style={{ backgroundColor: '#49b47e', color: '#0f0e0d' }}
            aria-hidden="true"
          >
            &#10003;
          </div>
          <div className="flex-1 min-w-0">
            <div className="mono text-[10px] uppercase tracking-[0.12em] font-semibold a-ok mb-1.5">
              COMPLETE · v{appVersion}
            </div>
            <DecryptedText />
            <h2 className="text-[22px] font-bold tracking-[-0.03em] m-0 mt-0.5 a-ink">
              Desktop is Ready
            </h2>
            <p className="text-[12px] a-ink-soft mt-2 mb-0 max-w-[470px] leading-[1.58]">
              All components have been installed to{' '}
              <span className="mono a-ink break-all">{installPath}</span>. Your Full Archival Node
              connects automatically on first launch.
            </p>
          </div>
        </div>

        <div className="a-band border a-border p-4">
          <label className="flex items-center gap-2.5 text-[12px] font-medium a-ink cursor-pointer">
            <input
              type="checkbox"
              className="a-check"
              checked={launchAfterInstall}
              onChange={(e) => setLaunchAfterInstall(e.target.checked)}
            />
            <span>Launch U-PoW Desktop now</span>
          </label>
        </div>
      </div>

      <footer className="h-[54px] shrink-0 px-5 border-t a-border a-band flex items-center justify-end">
        <button type="button" onClick={onFinish} className="a-btn-primary px-5 py-1.5">
          Finish
        </button>
      </footer>
    </div>
  );
};
