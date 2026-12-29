import { Fragment } from 'react';
import type { FC } from 'react';
import type { InstallerStep } from '@tauri-custom-installer/client';

interface StepIndicatorProps {
  step: InstallerStep;
  optionsPage?: 'destination' | 'ready';
  isUninstallMode?: boolean;
}

const STAGES = ['Setup', 'Location', 'Install', 'Done'] as const;

function resolveActiveStage(
  step: InstallerStep,
  optionsPage: 'destination' | 'ready' = 'destination'
): number {
  if (step === 'welcome' || step === 'license') return 0;
  if (step === 'options') return optionsPage === 'ready' ? 2 : 1;
  if (step === 'running_warning' || step === 'installing') return 2;
  if (step === 'completed') return 3;
  return optionsPage === 'ready' ? 2 : 1;
}

export const StepIndicator: FC<StepIndicatorProps> = ({
  step,
  optionsPage = 'destination',
  isUninstallMode,
}) => {
  if (isUninstallMode) {
    return <span className="text-[11px] font-semibold a-danger">Uninstall</span>;
  }

  const activeStage = resolveActiveStage(step, optionsPage);

  return (
    <nav className="stepper-row" aria-label="Installation progress">
      {STAGES.map((label, idx) => {
        const isDone = idx < activeStage;
        const isActive = idx === activeStage;
        const textColor = isActive ? '#ffb38b' : isDone ? '#d6cec4' : '#635b53';
        const fontWeight = isActive ? 600 : isDone ? 500 : 400;
        const lineColor = isDone ? '#7c5a48' : '#2e2a26';

        return (
          <Fragment key={label}>
            <span
              className="text-[11px] px-1"
              style={{ color: textColor, fontWeight }}
            >
              {label}
            </span>
            {idx < 3 && (
              <span
                className="stepper-line"
                style={{ backgroundColor: lineColor }}
                aria-hidden="true"
              />
            )}
          </Fragment>
        );
      })}
    </nav>
  );
};
