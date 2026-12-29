import type { FC } from 'react';

interface RunningWarningStepProps {
  appName: string;
  processNames?: string[];
  onTerminateAndContinue: () => void;
  onBack: () => void;
  onCancel: () => void;
}

export const RunningWarningStep: FC<RunningWarningStepProps> = ({
  appName,
  processNames = [],
  onTerminateAndContinue,
  onBack,
  onCancel,
}) => {
  return (
    <div className="flex-1 min-h-0 flex flex-col h-full">
      <div className="flex-1 min-h-0 p-6 flex flex-col justify-center">
        <div className="a-band border border-[#5c4320] p-5 space-y-3">
          <div className="mono text-[10px] uppercase tracking-[0.12em] font-semibold a-peach">
            APPLICATION RUNNING
          </div>
          <h2 className="text-[19px] font-bold tracking-[-0.02em] m-0 a-ink">
            {appName} is currently running
          </h2>
          <p className="text-[12px] a-ink-soft m-0 leading-[1.58]">
            Close the active instance so files in the install directory can be updated cleanly
            without lock conflicts.
          </p>
          {processNames.length > 0 && (
            <div className="px-3 py-2 a-inset border border-[#5c4320] text-[11px] mono a-peach truncate">
              Active: {processNames.join(', ')}
            </div>
          )}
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
            onClick={onTerminateAndContinue}
            className="a-btn-primary px-5 py-1.5"
          >
            Close App &amp; Continue
          </button>
        </div>
      </footer>
    </div>
  );
};
