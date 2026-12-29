import { Check, ShieldCheck } from 'lucide-react';
import type { FC } from 'react';
import type { InstallAction, InstallerStep } from '@tauri-custom-installer/client';
import { AppLogo } from '../AppLogo';

interface StepIndicatorProps {
  appName: string;
  version: string;
  action: InstallAction | string;
  step: InstallerStep;
  optionsPage?: 'destination' | 'ready';
  isUninstallMode?: boolean;
}

const STEPS = [
  { id: 'welcome', num: '01', label: 'Welcome', sub: 'Overview' },
  { id: 'license', num: '02', label: 'License', sub: 'MIT / Apache-2.0' },
  { id: 'destination', num: '03', label: 'Location', sub: 'Install folder' },
  { id: 'ready', num: '04', label: 'Shortcuts', sub: 'Ready to install' },
  { id: 'installing', num: '05', label: 'Install', sub: 'Extract files' },
  { id: 'completed', num: '06', label: 'Finish', sub: 'Launch app' },
] as const;

function resolveRank(step: InstallerStep, optionsPage: 'destination' | 'ready' = 'destination'): number {
  if (step === 'welcome') return 0;
  if (step === 'license') return 1;
  if (step === 'options') return optionsPage === 'ready' ? 3 : 2;
  if (step === 'running_warning') return 3;
  if (step === 'installing') return 4;
  if (step === 'completed') return 5;
  return optionsPage === 'ready' ? 3 : 2;
}

export const StepIndicator: FC<StepIndicatorProps> = ({
  appName,
  version,
  action,
  step,
  optionsPage = 'destination',
  isUninstallMode,
}) => {
  const rank = resolveRank(step, optionsPage);
  const isError = step === 'error' || step === 'cancelled';

  return (
    <aside className="w-[186px] h-full shrink-0 border-r border-[#1e222a] bg-[#0b0d10] flex flex-col justify-between p-3.5 select-none">
      <div>
        <div
          data-tauri-drag-region
          className="flex items-center gap-2.5 pb-3 border-b border-[#1e222a]"
        >
          <AppLogo className="w-7 h-7 shrink-0 pointer-events-none" />
          <div className="min-w-0 pointer-events-none">
            <div className="text-xs font-semibold text-[#f2f1ed] truncate">{appName}</div>
            <div className="flex items-center gap-1.5 mt-0.5">
              <span className="text-[10px] font-mono text-[#ffb38b]">v{version}</span>
              {isUninstallMode ? (
                <span className="px-1.5 py-0.5 rounded bg-[#2a1918] text-[#e37368] border border-[#4a2623] text-[9px] font-mono">
                  REMOVE
                </span>
              ) : action === 'upgrade' ? (
                <span className="px-1.5 py-0.5 rounded bg-[#2c2414] text-[#e9b95a] border border-[#4a3b1f] text-[9px] font-mono">
                  UPGRADE
                </span>
              ) : action === 'repair' ? (
                <span className="px-1.5 py-0.5 rounded bg-[#14261d] text-[#55c48c] border border-[#244435] text-[9px] font-mono">
                  REPAIR
                </span>
              ) : (
                <span className="text-[9px] font-mono text-[#a8afba]">TESTNET-2</span>
              )}
            </div>
          </div>
        </div>

        {isUninstallMode ? (
          <div className="mt-4 p-3 rounded-lg bg-[#14171c] border border-[#262b34] text-xs space-y-1">
            <div className="font-semibold text-[#e37368]">Uninstall Mode</div>
            <p className="text-[11px] text-[#a8afba] leading-relaxed">
              Removes installed binaries and shortcuts. Wallet keystores and chain data are preserved.
            </p>
          </div>
        ) : (
          <nav className="mt-3 space-y-1" aria-label="Installation steps">
            {STEPS.map((item, idx) => {
              const done = idx < rank && !isError;
              const active = idx === rank;
              return (
                <div
                  key={item.id}
                  className={`flex items-center gap-2 px-2 py-1.5 rounded-lg border transition-colors ${
                    active
                      ? isError
                        ? 'bg-[#2a1918] border-[#5c2e2a] text-[#e37368]'
                        : 'bg-[#1b1f26] border-[#333946] text-[#f2f1ed]'
                      : done
                        ? 'bg-transparent border-transparent text-[#a8afba]'
                        : 'bg-transparent border-transparent text-[#6f7785]'
                  }`}
                >
                  <div
                    className={`w-5 h-5 rounded flex items-center justify-center text-[9px] font-mono font-bold shrink-0 ${
                      done
                        ? 'bg-[#14261d] text-[#55c48c] border border-[#244435]'
                        : active
                          ? isError
                            ? 'bg-[#3a1f1d] text-[#e37368]'
                            : 'bg-[#ffb38b] text-[#27150d]'
                          : 'bg-[#14171c] text-[#6f7785] border border-[#1e222a]'
                    }`}
                  >
                    {done ? <Check size={11} strokeWidth={2.5} /> : item.num}
                  </div>
                  <div className="min-w-0">
                    <div className="text-[11px] font-medium leading-tight">{item.label}</div>
                    <div className="text-[9px] text-[#a8afba] opacity-70 truncate">{item.sub}</div>
                  </div>
                </div>
              );
            })}
          </nav>
        )}
      </div>

      <div className="px-2.5 py-2 rounded-lg bg-[#14171c] border border-[#1e222a] flex items-center gap-2 text-[10px] text-[#a8afba]">
        <ShieldCheck size={12} className="text-[#55c48c] shrink-0" />
        <span className="truncate font-mono">Ed25519 + ML-DSA-65</span>
      </div>
    </aside>
  );
};
