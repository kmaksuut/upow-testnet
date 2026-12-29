import type { FC } from 'react';
import type { PathValidation } from '@tauri-custom-installer/client';

interface DestinationStepProps {
  installPath: string;
  setInstallPath: (path: string) => void;
  onBrowse: () => void;
  installScope?: 'perUser' | 'perMachine';
  canChooseScope?: boolean;
  onScopeChange?: (scope: 'perUser' | 'perMachine') => void;
  validation: PathValidation | null;
  requiredBytes: number;
  createDesktopShortcut: boolean;
  setCreateDesktopShortcut: (val: boolean) => void;
  createStartMenuShortcut: boolean;
  setCreateStartMenuShortcut: (val: boolean) => void;
  autoLaunchOnStartup: boolean;
  setAutoLaunchOnStartup: (val: boolean) => void;
  onCancel: () => void;
  onBack: () => void;
  onNext: () => void;
}

export const DestinationStep: FC<DestinationStepProps> = ({
  installPath,
  setInstallPath,
  onBrowse,
  installScope = 'perUser',
  canChooseScope = false,
  onScopeChange,
  validation,
  requiredBytes,
  createDesktopShortcut,
  setCreateDesktopShortcut,
  createStartMenuShortcut,
  setCreateStartMenuShortcut,
  autoLaunchOnStartup,
  setAutoLaunchOnStartup,
  onCancel,
  onBack,
  onNext,
}) => {
  const isValid = validation ? validation.is_valid : true;
  const availBytes = validation?.available_bytes ?? 0;
  const availMb = Math.floor(availBytes / (1024 * 1024));
  const availLabel =
    availBytes <= 0
      ? '--'
      : availMb > 1024
        ? `${(availMb / 1024).toFixed(1)} GB`
        : `${availMb} MB`;
  const requiredMb = (Math.max(1024 * 1024, requiredBytes) / (1024 * 1024)).toFixed(1);

  return (
    <div className="flex-1 min-h-0 flex flex-col h-full">
      <div className="flex-1 min-h-0 px-6 py-5 flex flex-col justify-between">
        <div>
          <div className="mono text-[10px] uppercase tracking-[0.12em] a-peach font-semibold">
            DESTINATION &amp; OPTIONS
          </div>
          <h2 className="text-[19px] font-bold tracking-[-0.02em] m-0 mt-0.5 a-ink">
            Install Location and System Options
          </h2>
          <p className="text-[12px] a-ink-soft mt-1 mb-3">
            Application files are extracted to this folder. Wallet data stays safely in your user profile.
          </p>

          {canChooseScope && onScopeChange && (
            <div className="grid grid-cols-2 gap-1.5 mb-2.5">
              {(['perUser', 'perMachine'] as const).map((scope) => (
                <button
                  key={scope}
                  type="button"
                  onClick={() => onScopeChange(scope)}
                  className={`py-1.5 text-[11px] font-medium border rounded-[2px] ${
                    installScope === scope
                      ? 'a-band border-[#ffb38b] a-peach'
                      : 'a-inset a-border a-ink-soft hover:text-[#f2ede6]'
                  }`}
                >
                  {scope === 'perUser' ? 'Current User' : 'All Users'}
                </button>
              ))}
            </div>
          )}

          <label
            htmlFor="install-path-input"
            className="block mono text-[10px] uppercase tracking-[0.1em] a-ink-faint mb-1.5"
          >
            Target Folder
          </label>
          <div className="flex gap-2">
            <input
              id="install-path-input"
              type="text"
              value={installPath}
              onChange={(e) => setInstallPath(e.target.value)}
              className="flex-1 px-3 py-2 text-[11.5px] mono border a-border a-inset a-ink rounded-[2px] focus:border-[#ffb38b]"
            />
            <button
              type="button"
              onClick={onBrowse}
              className="a-btn-secondary px-3.5 py-2 shrink-0"
            >
              Browse&hellip;
            </button>
          </div>

          <div className="flex flex-wrap items-center gap-5 mt-2 text-[11px] mono a-ink-soft">
            <span>
              Required: <strong className="a-ink">{requiredMb} MB</strong>
            </span>
            <span>
              Available: <strong className="a-ok">{availLabel}</strong>
            </span>
            <span>
              Scope:{' '}
              <strong className="a-ink">
                {installScope === 'perMachine' ? 'All Users' : 'Current User'}
              </strong>
            </span>
          </div>

          {!isValid && (
            <div
              role="alert"
              className="mt-2 px-3 py-1.5 text-[11px] a-danger bg-[#261614] border border-[#5c2d27] rounded-[2px] truncate"
            >
              {validation?.error_message || 'Selected path is invalid or unwritable.'}
            </div>
          )}
        </div>

        <div className="a-band border a-border p-3.5 space-y-2">
          <div className="mono text-[9.5px] uppercase tracking-[0.1em] a-ink-faint pb-0.5">
            System Options
          </div>

          <label className="flex items-center justify-between text-[12px] a-ink cursor-pointer">
            <span className="flex items-center gap-2.5">
              <input
                type="checkbox"
                className="a-check"
                checked={createDesktopShortcut}
                onChange={(e) => setCreateDesktopShortcut(e.target.checked)}
              />
              <span>Create Desktop shortcut</span>
            </span>
            <span className="mono text-[10px] a-ink-faint">U-PoW Desktop.lnk</span>
          </label>

          <div className="border-t a-border" />

          <label className="flex items-center justify-between text-[12px] a-ink cursor-pointer">
            <span className="flex items-center gap-2.5">
              <input
                type="checkbox"
                className="a-check"
                checked={createStartMenuShortcut}
                onChange={(e) => setCreateStartMenuShortcut(e.target.checked)}
              />
              <span>Add to Start Menu</span>
            </span>
            <span className="mono text-[10px] a-ink-faint">Programs\U-PoW</span>
          </label>

          <div className="border-t a-border" />

          <label className="flex items-center justify-between text-[12px] a-ink cursor-pointer">
            <span className="flex items-center gap-2.5">
              <input
                type="checkbox"
                className="a-check"
                checked={autoLaunchOnStartup}
                onChange={(e) => setAutoLaunchOnStartup(e.target.checked)}
              />
              <span>Launch automatically when Windows starts</span>
            </span>
            <span className="mono text-[10px] a-ink-faint">Startup</span>
          </label>
        </div>
      </div>

      <footer className="h-[54px] shrink-0 px-5 border-t a-border a-band flex items-center justify-between">
        <button type="button" onClick={onCancel} className="a-btn-ghost px-3 py-1.5">
          Cancel
        </button>
        <div className="flex items-center gap-2">
          <button type="button" onClick={onBack} className="a-btn-secondary px-4 py-1.5">
            &larr; Back
          </button>
          <button
            type="button"
            onClick={onNext}
            disabled={!isValid}
            className="a-btn-primary px-5 py-1.5"
          >
            Review Summary &rarr;
          </button>
        </div>
      </footer>
    </div>
  );
};
