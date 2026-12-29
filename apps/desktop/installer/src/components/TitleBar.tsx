import { Minus, X } from 'lucide-react';
import type { FC } from 'react';

interface TitleBarProps {
  title: string;
  subtitle?: string;
  onClose: () => void;
  onMinimize?: () => void;
}

export const TitleBar: FC<TitleBarProps> = ({ title, subtitle, onClose, onMinimize }) => {
  return (
    <header
      data-tauri-drag-region
      className="h-10 w-full shrink-0 flex items-center justify-between px-4 border-b border-[#1e222a] bg-[#0b0d10] select-none"
    >
      <div className="flex items-center gap-2 text-xs pointer-events-none">
        <span className="font-semibold text-[#f2f1ed]">{title}</span>
        {subtitle && (
          <span className="text-[10px] font-mono text-[#a8afba] px-1.5 py-0.5 rounded bg-[#14171c] border border-[#262b34]">
            {subtitle}
          </span>
        )}
      </div>

      <div className="flex items-center gap-1">
        {onMinimize && (
          <button
            type="button"
            onClick={onMinimize}
            aria-label="Minimize"
            title="Minimize"
            className="w-7 h-7 flex items-center justify-center rounded text-[#a8afba] hover:text-[#f2f1ed] hover:bg-[#1b1f26] transition-colors"
          >
            <Minus size={14} />
          </button>
        )}
        <button
          type="button"
          onClick={onClose}
          aria-label="Close"
          title="Close"
          className="w-7 h-7 flex items-center justify-center rounded text-[#a8afba] hover:text-[#e37368] hover:bg-[#2a1918] transition-colors"
        >
          <X size={14} />
        </button>
      </div>
    </header>
  );
};
