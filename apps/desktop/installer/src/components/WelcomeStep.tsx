import type { FC } from 'react';
import type { InstallAction } from '@tauri-custom-installer/client';
import { DecryptedText } from './ui/DecryptedText';

interface WelcomeStepProps {
  appVersion: string;
  requiredBytes: number;
  action?: InstallAction | string;
  existingVersion?: string | null;
  onCancel: () => void;
  onNext: () => void;
}

export const WelcomeStep: FC<WelcomeStepProps> = ({
  appVersion,
  requiredBytes,
  action = 'install',
  existingVersion,
  onCancel,
  onNext,
}) => {
  const requiredMb = (Math.max(1024 * 1024, requiredBytes) / (1024 * 1024)).toFixed(1);
  const eyebrow =
    action === 'upgrade' && existingVersion
      ? `UPGRADE v${existingVersion} → v${appVersion} · WINDOWS X64`
      : action === 'repair'
        ? `REPAIR v${appVersion} · WINDOWS X64`
        : `VERSION ${appVersion} · WINDOWS X64`;

  return (
    <div className="flex-1 min-h-0 flex flex-col h-full">
      <div className="flex-1 min-h-0 px-10 py-8 flex flex-col justify-between">
        <div className="my-auto">
          <div className="mono text-[10px] tracking-[0.14em] uppercase a-peach font-semibold mb-3">
            {eyebrow}
          </div>
          <DecryptedText />
          <h1 className="text-[34px] leading-[1.06] font-bold tracking-[-0.035em] mt-1 mb-3.5 a-ink">
            Desktop Setup
          </h1>
          <p className="text-[13px] leading-[1.6] a-ink-soft m-0 max-w-[490px]">
            Installs the desktop wallet, local node service, CLI tool, and uninstaller in one clean package configured for immediate local use.
          </p>
        </div>

        <div className="pt-5 border-t a-border flex items-center justify-between gap-4">
          <div className="flex items-center gap-5 text-[11px] mono">
            <div>
              <span className="a-ink-faint block text-[9.5px] uppercase tracking-[0.06em]">
                Package
              </span>
              <strong className="a-ink">20.07 MB</strong>
            </div>
            <div className="w-px h-6 bg-[#2a2623]" aria-hidden="true" />
            <div>
              <span className="a-ink-faint block text-[9.5px] uppercase tracking-[0.06em]">
                Disk Space
              </span>
              <strong className="a-ink">{requiredMb} MB</strong>
            </div>
            <div className="w-px h-6 bg-[#2a2623]" aria-hidden="true" />
            <div>
              <span className="a-ink-faint block text-[9.5px] uppercase tracking-[0.06em]">
                License
              </span>
              <strong className="a-ok">MIT</strong>
            </div>
          </div>
          <div className="mono text-[10.5px] a-ink-faint">Open Source · Local-First</div>
        </div>
      </div>

      <footer className="h-[54px] shrink-0 px-5 border-t a-border a-band flex items-center justify-between">
        <button type="button" onClick={onCancel} className="a-btn-ghost px-3 py-1.5">
          Cancel
        </button>
        <button type="button" onClick={onNext} className="a-btn-primary px-5 py-1.5">
          Continue &rarr;
        </button>
      </footer>
    </div>
  );
};
