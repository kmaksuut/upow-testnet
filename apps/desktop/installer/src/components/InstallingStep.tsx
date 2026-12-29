import { Loader2, XCircle } from 'lucide-react';
import type { FC } from 'react';
import type { InstallProgress } from '@tauri-custom-installer/client';

interface InstallingStepProps {
  appName: string;
  progress: InstallProgress;
  onCancel?: () => void;
}

export const InstallingStep: FC<InstallingStepProps> = ({ appName, progress, onCancel }) => {
  const percent = Math.min(100, Math.max(0, Math.round(progress.percent || 0)));
  const speedMb = ((progress.speed_bps || 0) / (1024 * 1024)).toFixed(1);
  const eta = progress.eta_seconds ?? 0;

  const stageLabel =
    progress.stage === 'verifying'
      ? 'Verifying Ed25519 + ML-DSA-65 package signature...'
      : progress.stage === 'extracting'
        ? 'Extracting upow-desktop.exe and upow-cli.exe...'
        : progress.stage === 'creating_shortcuts'
          ? 'Creating Windows shortcuts...'
          : progress.stage === 'registering'
            ? 'Registering installation and uninstaller...'
            : 'Finalizing installation...';

  return (
    <div className="flex-1 flex flex-col justify-between px-6 py-5 h-full">
      <div className="my-auto space-y-4">
        <div className="flex items-end justify-between">
          <div>
            <div className="inline-flex items-center gap-1.5 text-[10px] font-mono uppercase tracking-wider text-[#ffb38b]">
              <Loader2 size={11} className="animate-spin" />
              <span>Installing</span>
            </div>
            <h2 className="text-lg font-bold text-[#f2f1ed] mt-0.5 truncate max-w-[300px]">
              {appName}
            </h2>
          </div>
          <span className="text-3xl font-bold font-mono tabular-nums text-[#ffb38b]">
            {percent}%
          </span>
        </div>

        <div className="space-y-1.5">
          <div className="w-full h-2.5 rounded-full bg-[#1b1f26] border border-[#262b34] overflow-hidden">
            <div
              className="h-full rounded-full bg-[#ffb38b] transition-all duration-200"
              style={{ width: `${percent}%` }}
            />
          </div>
          <p className="text-[11px] text-[#a8afba]">{stageLabel}</p>
        </div>

        <div className="grid grid-cols-3 gap-2.5">
          <div className="upow-card px-3 py-2">
            <div className="text-[9px] font-mono uppercase text-[#a8afba]">Speed</div>
            <div className="text-xs font-mono font-semibold text-[#f2f1ed] tabular-nums mt-0.5">
              {speedMb} MB/s
            </div>
          </div>
          <div className="upow-card px-3 py-2">
            <div className="text-[9px] font-mono uppercase text-[#a8afba]">ETA</div>
            <div className="text-xs font-mono font-semibold text-[#f2f1ed] tabular-nums mt-0.5">
              {eta > 0 ? `${eta}s` : '--'}
            </div>
          </div>
          <div className="upow-card px-3 py-2">
            <div className="text-[9px] font-mono uppercase text-[#a8afba]">Files</div>
            <div className="text-xs font-mono font-semibold text-[#55c48c] tabular-nums mt-0.5">
              {progress.files_completed}
              {progress.total_files > 0 ? `/${progress.total_files}` : ''}
            </div>
          </div>
        </div>

        <div className="px-3 py-1.5 rounded-lg bg-[#0b0d10] border border-[#1e222a] text-[11px] text-[#a8afba] font-mono truncate">
          {progress.current_file || 'Preparing extraction pipeline...'}
        </div>
      </div>

      <div className="flex items-center justify-end pt-4 border-t border-[#1e222a]">
        {onCancel && (
          <button
            type="button"
            onClick={onCancel}
            className="upow-btn-secondary px-3.5 py-2 flex items-center gap-1.5"
          >
            <XCircle size={13} />
            <span>Cancel</span>
          </button>
        )}
      </div>
    </div>
  );
};
