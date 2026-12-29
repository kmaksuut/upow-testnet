import { AlertTriangle, RefreshCw, XCircle } from 'lucide-react';
import type { FC } from 'react';

interface RunningWarningStepProps {
  appName: string;
  processNames?: string[];
  onTerminateAndContinue: () => void;
  onCancel: () => void;
}

export const RunningWarningStep: FC<RunningWarningStepProps> = ({
  appName,
  processNames = [],
  onTerminateAndContinue,
  onCancel,
}) => {
  return (
    <div className="flex-1 flex flex-col justify-between px-6 py-5 h-full">
      <div className="my-auto space-y-4">
        <div className="upow-card p-5 border-[#4a3b1f]">
          <div className="w-10 h-10 rounded-lg bg-[#2c2414] border border-[#4a3b1f] flex items-center justify-center text-[#e9b95a] mb-3">
            <AlertTriangle size={20} />
          </div>
          <h2 className="text-lg font-bold text-[#f2f1ed]">{appName} is currently running</h2>
          <p className="text-xs text-[#a8afba] mt-1.5 leading-relaxed">
            Close the active instance so files in the install directory can be updated cleanly without lock conflicts.
          </p>
          {processNames.length > 0 && (
            <div className="mt-3 px-2.5 py-1.5 rounded bg-[#0b0d10] border border-[#4a3b1f] text-[11px] font-mono text-[#e9b95a] truncate">
              Active: {processNames.join(', ')}
            </div>
          )}
        </div>
      </div>

      <div className="flex items-center justify-between pt-4 border-t border-[#1e222a]">
        <button
          type="button"
          onClick={onCancel}
          className="upow-btn-secondary px-4 py-2 flex items-center gap-1.5"
        >
          <XCircle size={13} />
          <span>Back</span>
        </button>

        <button
          type="button"
          onClick={onTerminateAndContinue}
          className="px-5 py-2 rounded-lg bg-[#e9b95a] text-[#231908] font-bold text-xs flex items-center gap-2"
        >
          <RefreshCw size={13} />
          <span>Close App &amp; Continue</span>
        </button>
      </div>
    </div>
  );
};
