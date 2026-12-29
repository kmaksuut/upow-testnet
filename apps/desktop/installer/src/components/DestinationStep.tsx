import { ArrowLeft, ArrowRight, Folder, FolderOpen, HardDrive, Info } from 'lucide-react';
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
  onBack,
  onNext,
}) => {
  const isValid = validation ? validation.is_valid : true;
  const availBytes = validation?.available_bytes ?? 0;
  const availMb = Math.floor(availBytes / (1024 * 1024));
  const requiredMb = Math.max(1, Math.ceil(requiredBytes / (1024 * 1024)));
  const ratioPct =
    availBytes > 0 ? Math.min(100, Math.max(4, (requiredBytes / availBytes) * 100)) : 100;

  return (
    <div className="flex-1 flex flex-col justify-between px-6 py-4 h-full">
      <div className="space-y-3.5 my-auto">
        <div className="flex items-center justify-between">
          <div>
            <h2 className="text-base font-bold text-[#f2f1ed] flex items-center gap-2">
              <Folder size={16} className="text-[#ffb38b] shrink-0" />
              <span>Install Location</span>
            </h2>
            <p className="text-[11px] text-[#a8afba] mt-0.5">
              Choose where U-PoW Desktop and its CLI sidecar will be installed.
            </p>
          </div>
          <span className="text-[10px] font-mono text-[#a8afba]">Step 3 / 4</span>
        </div>

        {canChooseScope && onScopeChange && (
          <div className="grid grid-cols-2 gap-1.5 p-1 rounded-lg bg-[#14171c] border border-[#262b34]">
            {(['perUser', 'perMachine'] as const).map((scope) => (
              <button
                key={scope}
                type="button"
                onClick={() => onScopeChange(scope)}
                className={`py-1.5 rounded-md text-[11px] font-medium transition-colors ${
                  installScope === scope
                    ? 'bg-[#1b1f26] text-[#ffb38b] border border-[#333946]'
                    : 'text-[#a8afba] hover:text-[#f2f1ed] border border-transparent'
                }`}
              >
                {scope === 'perUser' ? 'Current user (Recommended)' : 'All users (Admin)'}
              </button>
            ))}
          </div>
        )}

        <div className="upow-card p-3.5 space-y-3">
          <div className="flex items-center gap-2">
            <div className="flex-1 flex items-center px-3 py-2 rounded-lg bg-[#0e1013] border border-[#262b34] focus-within:border-[#ffb38b] transition-colors">
              <Folder size={14} className="text-[#ffb38b] mr-2 shrink-0" />
              <input
                type="text"
                value={installPath}
                onChange={(e) => setInstallPath(e.target.value)}
                aria-label="Destination folder"
                className="w-full bg-transparent outline-none font-mono text-[11px] text-[#f2f1ed]"
              />
            </div>
            <button
              type="button"
              onClick={onBrowse}
              className="upow-btn-secondary px-3 py-2 flex items-center gap-1.5 shrink-0"
            >
              <FolderOpen size={14} className="text-[#ffb38b]" />
              <span>Browse</span>
            </button>
          </div>

          <div className="space-y-1.5">
            <div className="flex items-center justify-between text-[11px] font-mono text-[#a8afba]">
              <span className="flex items-center gap-1.5">
                <HardDrive size={12} className="text-[#ffb38b]" />
                <span>
                  Available:{' '}
                  {availMb > 1024 ? `${(availMb / 1024).toFixed(1)} GB` : `${availMb} MB`}
                </span>
              </span>
              <span>Required: {requiredMb} MB</span>
            </div>
            <div className="w-full h-1.5 rounded-full bg-[#1b1f26] overflow-hidden">
              <div
                className={`h-full rounded-full transition-all ${
                  isValid ? 'bg-[#ffb38b]' : 'bg-[#e37368]'
                }`}
                style={{ width: `${ratioPct}%` }}
              />
            </div>
          </div>
        </div>

        {!isValid && (
          <div
            role="alert"
            className="text-[11px] text-[#e37368] flex items-center gap-1.5 bg-[#2a1918] border border-[#5c2e2a] px-3 py-2 rounded-lg"
          >
            <Info size={13} className="shrink-0" />
            <span className="truncate">
              {validation?.error_message || 'Selected path is invalid or unwritable.'}
            </span>
          </div>
        )}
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
          onClick={onNext}
          disabled={!isValid}
          className="upow-btn-primary px-5 py-2 flex items-center gap-1.5"
        >
          <span>Next</span>
          <ArrowRight size={14} />
        </button>
      </div>
    </div>
  );
};
