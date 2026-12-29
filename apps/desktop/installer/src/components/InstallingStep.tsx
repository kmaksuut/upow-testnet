import { useEffect, useState } from 'react';
import type { FC } from 'react';
import type { InstallProgress } from '@tauri-custom-installer/client';

interface InstallingStepProps {
  requiredBytes: number;
  progress: InstallProgress;
  onCancel?: () => void;
}

interface LogEntry {
  pct: number;
  msg: string;
}

function resolveStageLabel(stage?: string): string {
  switch (stage) {
    case 'verifying':
      return 'Preparing installation package...';
    case 'extracting':
      return 'Extracting upow-desktop.exe and upow-cli.exe...';
    case 'creating_shortcuts':
      return 'Creating Windows shortcuts...';
    case 'registering':
      return 'Registering application and Uninstaller...';
    default:
      return 'Finalizing installation...';
  }
}

export const InstallingStep: FC<InstallingStepProps> = ({
  requiredBytes,
  progress,
  onCancel,
}) => {
  const percent = Math.min(100, Math.max(0, Math.round(progress.percent || 0)));
  const done = percent >= 100;
  const speedMb = done ? '—' : `${((progress.speed_bps || 0) / (1024 * 1024)).toFixed(1)} MB/s`;
  const requiredMb = (Math.max(1024 * 1024, requiredBytes) / (1024 * 1024)).toFixed(1);
  const stageLabel = done
    ? 'Installation complete. Ready to launch.'
    : resolveStageLabel(progress.stage);

  const [logs, setLogs] = useState<LogEntry[]>([
    { pct: Math.max(0, percent), msg: stageLabel },
  ]);

  useEffect(() => {
    setLogs((prev) => {
      const last = prev[prev.length - 1];
      if (last && last.msg === stageLabel) {
        if (last.pct === percent) return prev;
        return [...prev.slice(0, -1), { pct: percent, msg: stageLabel }];
      }
      return [...prev, { pct: percent, msg: stageLabel }];
    });
  }, [percent, stageLabel]);

  const filesText =
    progress.total_files > 0
      ? `${progress.files_completed} / ${progress.total_files}`
      : `${progress.files_completed}`;

  return (
    <div className="flex-1 min-h-0 flex flex-col h-full">
      <div className="flex-1 min-h-0 p-6 flex flex-col justify-between">
        <div>
          <div className="flex items-baseline justify-between mb-1">
            <div>
              <div
                className={`mono text-[10px] uppercase tracking-[0.12em] font-semibold ${
                  done ? 'a-ok' : 'a-peach'
                }`}
              >
                {done ? 'COMPLETE' : 'INSTALLING'}
              </div>
              <h2 className="text-[19px] font-bold tracking-[-0.02em] m-0 mt-0.5 a-ink">
                {done ? 'Files Installed Successfully' : 'Installing U-PoW Desktop…'}
              </h2>
            </div>
            <div className="mono text-[26px] font-bold leading-none tabular-nums a-peach">
              {percent}
              <span className="text-[13px] a-ink-faint">%</span>
            </div>
          </div>

          <div className="w-full h-3 mt-3.5 border a-border a-band">
            <div
              style={{
                width: `${percent}%`,
                height: '100%',
                backgroundColor: done ? '#49b47e' : '#ffb38b',
                transition: 'width 140ms linear',
              }}
            />
          </div>

          <div className="flex items-center justify-between text-[11px] mono mt-2 a-ink-soft">
            <span className="truncate pr-3">{stageLabel}</span>
            <span className="shrink-0">{done ? 'Finished' : 'Full Archival Node'}</span>
          </div>

          <div className="grid grid-cols-3 gap-2 mt-3.5">
            <div className="border a-border a-band px-3 py-2">
              <div className="mono text-[9.5px] uppercase a-ink-faint">Speed</div>
              <div className="mono text-[12px] font-semibold a-ink tabular-nums mt-0.5">
                {speedMb}
              </div>
            </div>
            <div className="border a-border a-band px-3 py-2">
              <div className="mono text-[9.5px] uppercase a-ink-faint">Files</div>
              <div className="mono text-[12px] font-semibold a-ok tabular-nums mt-0.5">
                {filesText}
              </div>
            </div>
            <div className="border a-border a-band px-3 py-2">
              <div className="mono text-[9.5px] uppercase a-ink-faint">Disk</div>
              <div className="mono text-[12px] font-semibold a-ink tabular-nums mt-0.5">
                {requiredMb} MB
              </div>
            </div>
          </div>
        </div>

        <div className="border a-border a-inset p-3.5 h-[132px] a-scroll mono text-[10.5px] leading-[1.65] text-[#d2c8bc]">
          {logs.map((entry, idx) => (
            <div key={`${idx}-${entry.msg}`} className="flex gap-3">
              <span className="a-ink-faint w-9 shrink-0">
                [{String(entry.pct).padStart(3, ' ')}%]
              </span>
              <span className={entry.pct >= 100 ? 'a-ok' : 'a-ink'}>{entry.msg}</span>
            </div>
          ))}
        </div>
      </div>

      <footer className="h-[54px] shrink-0 px-5 border-t a-border a-band flex items-center justify-between">
        <div>
          {onCancel && (
            <button
              type="button"
              onClick={onCancel}
              disabled={done}
              className="a-btn-ghost px-3 py-1.5"
            >
              Cancel
            </button>
          )}
        </div>
        <button type="button" disabled className="a-btn-primary px-5 py-1.5">
          {done ? 'Finish →' : 'Installing…'}
        </button>
      </footer>
    </div>
  );
};
