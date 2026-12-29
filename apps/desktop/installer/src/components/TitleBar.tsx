import type { FC } from 'react';
import type { InstallerStep } from '@tauri-custom-installer/client';
import { AppLogo } from './AppLogo';
import { StepIndicator } from './ui/StepIndicator';

interface TitleBarProps {
  version: string;
  step: InstallerStep;
  optionsPage?: 'destination' | 'ready';
  isUninstallMode?: boolean;
  onClose: () => void;
  onMinimize?: () => void;
}

export const TitleBar: FC<TitleBarProps> = ({
  version,
  step,
  optionsPage = 'destination',
  isUninstallMode,
  onClose,
  onMinimize,
}) => {
  return (
    <header
      data-tauri-drag-region
      className="h-[44px] w-full shrink-0 flex items-center justify-between pl-3.5 pr-0 border-b a-border a-band select-none"
    >
      <div className="flex items-center gap-2 shrink-0 pointer-events-none">
        <AppLogo className="w-5 h-5 shrink-0" />
        <span className="text-[12px] font-bold tracking-[-0.01em] a-ink">U-PoW</span>
        <span className="mono text-[10px] a-ink-faint">{version}</span>
      </div>

      <div className="flex items-center pointer-events-none">
        <StepIndicator
          step={step}
          optionsPage={optionsPage}
          isUninstallMode={isUninstallMode}
        />
      </div>

      <div className="flex items-center h-full shrink-0">
        {onMinimize && (
          <button
            type="button"
            onClick={onMinimize}
            aria-label="Minimize"
            title="Minimize"
            className="a-win-btn w-[38px] h-full text-[13px] flex items-center justify-center"
          >
            &#8212;
          </button>
        )}
        <button
          type="button"
          onClick={onClose}
          aria-label="Close"
          title="Close"
          className="a-win-close w-[38px] h-full text-[15px] flex items-center justify-center"
        >
          &times;
        </button>
      </div>
    </header>
  );
};
