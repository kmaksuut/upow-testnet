import { ArrowRight, HardDrive, ShieldCheck } from 'lucide-react';
import type { FC } from 'react';
import type { InstallAction } from '@tauri-custom-installer/client';

interface WelcomeStepProps {
  appName: string;
  appVersion: string;
  publisher: string;
  action?: InstallAction | string;
  existingVersion?: string | null;
  onCancel: () => void;
  onNext: () => void;
}

export const WelcomeStep: FC<WelcomeStepProps> = ({
  appName,
  appVersion,
  publisher,
  action = 'install',
  existingVersion,
  onCancel,
  onNext,
}) => {
  return (
    <div className="flex-1 flex flex-col justify-between px-6 py-5 h-full">
      <div className="space-y-4 my-auto">
        <div>
          <div className="flex items-center justify-between mb-2">
            <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded bg-[#1b1f26] border border-[#262b34] text-[10px] font-mono text-[#ffb38b]">
              {action === 'upgrade' && existingVersion
                ? `UPGRADE v${existingVersion} → v${appVersion}`
                : action === 'repair'
                  ? `REPAIR v${appVersion}`
                  : `UPOW-TESTNET-2 · v${appVersion}`}
            </span>
            <span className="text-[10px] font-mono text-[#a8afba]">Step 1 / 4</span>
          </div>
          <h1 className="text-[22px] font-bold tracking-tight text-[#f2f1ed] leading-tight">
            Install {appName}
          </h1>
          <p className="text-xs text-[#a8afba] mt-1">
            Argon2d CPU Node &amp; Post-Quantum ML-DSA-44 Wallet · {publisher}
          </p>
          <p className="text-xs text-[#a8afba] mt-3 leading-relaxed">
            Installs <strong className="text-[#f2f1ed] font-medium">upow-desktop.exe</strong> and the matching{' '}
            <strong className="text-[#f2f1ed] font-medium">upow-cli.exe</strong> sidecar. Open-source dual licensed under MIT / Apache-2.0 with zero obfuscation.
          </p>
        </div>

        <div className="grid grid-cols-2 gap-3">
          <div className="upow-card p-3.5">
            <div className="flex items-start gap-2.5">
              <div className="p-1.5 rounded-md bg-[#14261d] border border-[#244435] text-[#55c48c] shrink-0">
                <ShieldCheck size={15} />
              </div>
              <div className="text-xs">
                <div className="font-semibold text-[#f2f1ed]">Ed25519 + ML-DSA-65</div>
                <p className="text-[11px] text-[#a8afba] mt-0.5 leading-snug">
                  Hybrid SFX V4 verified package &amp; atomic rollback
                </p>
              </div>
            </div>
          </div>

          <div className="upow-card p-3.5">
            <div className="flex items-start gap-2.5">
              <div className="p-1.5 rounded-md bg-[#1b1f26] border border-[#262b34] text-[#ffb38b] shrink-0">
                <HardDrive size={15} />
              </div>
              <div className="text-xs">
                <div className="font-semibold text-[#f2f1ed]">Data Preserved</div>
                <p className="text-[11px] text-[#a8afba] mt-0.5 leading-snug">
                  Wallets &amp; chain DB in %LOCALAPPDATA% stay safe
                </p>
              </div>
            </div>
          </div>
        </div>
      </div>

      <div className="flex items-center justify-between pt-4 border-t border-[#1e222a]">
        <button type="button" onClick={onCancel} className="upow-btn-secondary px-4 py-2">
          Cancel
        </button>

        <button
          type="button"
          onClick={onNext}
          className="upow-btn-primary px-5 py-2 flex items-center gap-1.5"
        >
          <span>Next</span>
          <ArrowRight size={14} />
        </button>
      </div>
    </div>
  );
};
