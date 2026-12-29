import React from "react";
import {
  Activity,
  LayoutDashboard,
  Pickaxe,
  Search,
  Settings,
  Shield,
  Wallet,
} from "@upow/ui";
import type { NavTab } from "../lib/types";

const NAV_ITEMS: Array<{ id: NavTab; label: string; Icon: React.ComponentType<{ size?: number }> }> = [
  { id: "overview", label: "Overview", Icon: LayoutDashboard },
  { id: "wallet", label: "Wallet", Icon: Wallet },
  { id: "policies", label: "Policies", Icon: Shield },
  { id: "explorer", label: "Explorer", Icon: Search },
  { id: "miner", label: "Miner", Icon: Pickaxe },
  { id: "status", label: "Network Status", Icon: Activity },
  { id: "settings", label: "Settings", Icon: Settings },
];

/**
 * Hover/focus overlay icon rail (DESK-01).
 * Track stays strictly 56px wide so main workspace NEVER shifts when expanded.
 * Zero tooltips on sidebar items (DESK-08).
 */
export function SidebarRail({
  activeTab,
  onSelectTab,
}: {
  activeTab: NavTab;
  onSelectTab: (tab: NavTab) => void;
}) {
  return (
    <div className="sidebar-track">
      <nav className="sidebar-rail" aria-label="Main navigation">
        {NAV_ITEMS.map(({ id, label, Icon }) => (
          <button
            key={id}
            type="button"
            className="side-btn"
            aria-current={activeTab === id ? "page" : undefined}
            aria-label={label}
            onClick={(e) => {
              onSelectTab(id);
              (e.currentTarget as HTMLButtonElement).blur();
            }}
          >
            <Icon size={18} />
            <span className="side-label">{label}</span>
          </button>
        ))}
      </nav>
    </div>
  );
}
