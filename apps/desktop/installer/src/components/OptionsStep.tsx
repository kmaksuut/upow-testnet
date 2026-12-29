import { ArrowLeft, ArrowRight, FolderCheck, SlidersHorizontal } from 'lucide-react';
import type { FC } from 'react';
import type { InstallAction } from '@tauri-custom-installer/client';

interface OptionsStepProps {
  appName: string;
  installPath: string;
  installScope?: 'perUser' | 'perMachine';
  requiredBytes: number;
  action?: InstallAction | string;
  createDesktopShortcut: boolean;
  setCreateDesktopShortcut: (val: boolean) => void;
  createStartMenuShortcut: boolean;
  setCreateStartMenuShortcut: (val: boolean) => void;
  autoLaunchOnStartup: boolean;
  setAutoLaunchOnStartup: (val: boolean) => void;
  onBack: () => void;
  onInstall: () => void;
}

function SwitchRow({
  label,
  checked,
  onChange,
}: {
  label: string;
  checked: boolean;
  onChange: (val: boolean) => void;
}) {
  return (
    <div className="upow-card px-3.5 py-2.5">
      <button
        type="button"
        role="switch"
        aria-checked={checked}
        onClick={() => onChange(!checked)}
        className="w-full flex items-center justify-between text-left"
      >
        <span className="text-xs text-[#f2f1ed]">{label}</span>
        <span
          className={`w-9 h-5 rounded-full p-0.5 transition-colors flex items-center ${
            checked ? 'bg-[#ffb38b] justify-end' : 'bg-[#262b34] justify-start'
          }`}
        >
          <span
            className={`w-4 h-4 rounded-full ${checked ? 'bg-[#27150d]' : 'bg-[#a8afba]'}`}
          />
        </span>
      </button>
    </div>
  );
}

export const OptionsStep: FC<OptionsStepProps> = ({
  appName,
  installPath,
  installScope = 'perUser',
  requiredBytes,
  action = 'install',
  createDesktopShortcut,
  setCreateDesktopShortcut,
  createStartMenuShortcut,
  setCreateStartMenuShortcut,
  autoLaunchOnStartup,
  setAutoLaunchOnStartup,
  onBack,
  onInstall,
}) => {
  const requiredMb = Math.max(1, Math.ceil(requiredBytes / (1024 * 1024)));
  const ctaLabel =
    action === 'upgrade' ? 'Upgrade' : action === 'repair' ? 'Repair' : 'Install';

  return (
    <div className="flex-1 flex flex-col justify-between px-6 py-4 h-full">
      <div className="space-y-3 my-auto">
        <div className="flex items-center justify-between">
          <div>
            <h2 className="text-base font-bold text-[#f2f1ed] flex items-center gap-2">
              <SlidersHorizontal size={16} className="text-[#ffb38b] shrink-0" />
              <span>Shortcuts &amp; Ready to Install</span>
            </h2>
            <p className="text-[11px] text-[#a8afba] mt-0.5">
              Choose Windows integration options and click {ctaLabel} to set up {appName}.
            </p>
          </div>
          <span className="text-[10px] font-mono text-[#a8afba]">Step 4 / 4</span>
        </div>

        <div className="space-y-2">
          <SwitchRow
            label="Create Desktop shortcut"
            checked={createDesktopShortcut}
            onChange={setCreateDesktopShortcut}
          />
          <SwitchRow
            label="Create Start Menu shortcut"
            checked={createStartMenuShortcut}
            onChange={setCreateStartMenuShortcut}
          />
          <SwitchRow
            label="Launch automatically with Windows"
            checked={autoLaunchOnStartup}
            onChange={setAutoLaunchOnStartup}
          />
        </div>

        <div className="px-3.5 py-2.5 rounded-lg bg-[#0b0d10] border border-[#262b34] space-y-1">
          <div className="flex items-center justify-between text-[10px] font-mono uppercase tracking-wider text-[#a8afba]">
            <span className="flex items-center gap-1.5 text-[#55c48c]">
              <FolderCheck size={12} />
              <span>Install Summary</span>
            </span>
            <span>
              {installScope === 'perMachine' ? 'All users' : 'Current user'} · {requiredMb} MB
            </span>
          </div>
          <div className="text-[11px] font-mono text-[#f2f1ed] truncate" title={installPath}>
            {installPath}
          </div>
        </div>
      </div>

      <div className="flex items-center justify-between pt-3.5 border-t border-[#1e222a]">
        <button
          type="button"
          onClick={onBack}
          className="upow-btn-secondary px-3.5 py-2 flex items-center gap-1.5"
        >
          <ArrowLeft size={13} />
          <span>Back</span>
        </button>

        <button
          type="button"
          onClick={onInstall}
          className="upow-btn-primary px-6 py-2 flex items-center gap-1.5"
        >
          <span>{ctaLabel}</span>
          <ArrowRight size={14} />
        </button>
      </div>
    </div>
  );
};
