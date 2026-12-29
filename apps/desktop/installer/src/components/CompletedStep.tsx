import { Check, FolderCheck, Play } from 'lucide-react';
import type { FC } from 'react';

interface CompletedStepProps {
  appName: string;
  installPath: string;
  launchAfterInstall: boolean;
  setLaunchAfterInstall: (val: boolean) => void;
  onFinish: () => void;
}

export const CompletedStep: FC<CompletedStepProps> = ({
  appName,
  installPath,
  launchAfterInstall,
  setLaunchAfterInstall,
  onFinish,
}) => {
  return (
    <div className="flex-1 flex flex-col justify-between px-6 py-5 h-full">
      <div className="space-y-4 my-auto">
        <div className="flex items-center gap-3.5">
          <div className="w-11 h-11 rounded-xl bg-[#14261d] border border-[#244435] flex items-center justify-center text-[#55c48c] shrink-0">
            <Check size={24} strokeWidth={2.5} />
          </div>
          <div>
            <div className="text-[10px] font-mono uppercase tracking-wider text-[#55c48c]">
              Installation Complete
            </div>
            <h2 className="text-xl font-bold text-[#f2f1ed]">{appName} is ready</h2>
          </div>
        </div>

        <div className="px-3.5 py-2.5 rounded-lg bg-[#0b0d10] border border-[#262b34] flex items-center gap-2 text-[11px] font-mono text-[#a8afba]">
          <FolderCheck size={14} className="text-[#55c48c] shrink-0" />
          <span className="truncate text-[#f2f1ed]">{installPath}</span>
        </div>

        <div className="upow-card px-3.5 py-2.5">
          <button
            type="button"
            role="switch"
            aria-checked={launchAfterInstall}
            onClick={() => setLaunchAfterInstall(!launchAfterInstall)}
            className="w-full flex items-center justify-between text-left"
          >
            <span className="flex items-center gap-2 text-xs font-medium text-[#f2f1ed]">
              <Play size={13} className="text-[#ffb38b]" />
              <span>Launch {appName} now</span>
            </span>
            <span
              className={`w-9 h-5 rounded-full p-0.5 transition-colors flex items-center ${
                launchAfterInstall ? 'bg-[#ffb38b] justify-end' : 'bg-[#262b34] justify-start'
              }`}
            >
              <span
                className={`w-4 h-4 rounded-full ${
                  launchAfterInstall ? 'bg-[#27150d]' : 'bg-[#a8afba]'
                }`}
              />
            </span>
          </button>
        </div>
      </div>

      <div className="flex items-center justify-end pt-4 border-t border-[#1e222a]">
        <button type="button" onClick={onFinish} className="upow-btn-primary px-6 py-2">
          {launchAfterInstall ? 'Launch & Finish' : 'Finish'}
        </button>
      </div>
    </div>
  );
};
