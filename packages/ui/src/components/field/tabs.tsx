"use client";
// Accessible tablist (roving tabindex, arrow keys, Home/End). Independent of the URL hash.
import { useRef, type KeyboardEvent, type ReactNode } from "react";
import { cn } from "@/lib/utils";

export interface TabDef<T extends string> { id: T; label: string; icon?: ReactNode }

export function Tabs<T extends string>({ tabs, value, onChange, label, idPrefix, size = "md" }: { tabs: TabDef<T>[]; value: T; onChange(v: T): void; label: string; idPrefix: string; size?: "sm" | "md" | "lg" }) {
  const refs = useRef<Record<string, HTMLButtonElement | null>>({});
  const move = (e: KeyboardEvent, i: number) => {
    let n = i;
    if (e.key === "ArrowRight") n = (i + 1) % tabs.length;
    else if (e.key === "ArrowLeft") n = (i - 1 + tabs.length) % tabs.length;
    else if (e.key === "Home") n = 0;
    else if (e.key === "End") n = tabs.length - 1;
    else return;
    e.preventDefault();
    onChange(tabs[n].id);
    refs.current[tabs[n].id]?.focus();
  };
  return (
    <div role="tablist" aria-label={label} className={cn("flex flex-wrap gap-0.5", size === "sm" ? "px-1" : "rounded-[18px] border border-line bg-surface-2 p-1", size === "lg" && "grid grid-cols-2 @lg:grid-cols-4")}>
      {tabs.map((tab, i) => {
        const on = tab.id === value;
        return (
          <button
            key={tab.id} ref={(el) => { refs.current[tab.id] = el; }}
            role="tab" id={`${idPrefix}-tab-${tab.id}`} aria-selected={on} aria-controls={`${idPrefix}-panel-${tab.id}`} tabIndex={on ? 0 : -1}
            data-tour={size === "lg" ? `group-${tab.id}` : `tab-${tab.id}`}
            onClick={() => onChange(tab.id)} onKeyDown={(e) => move(e, i)}
            className={cn(
              "flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-full font-medium transition-all",
              size === "lg" ? "justify-center px-3 py-2 text-sm" : size === "sm" ? "px-2.5 py-1 text-xs" : "px-3 py-1.5 text-[13px]",
              size === "sm"
                ? on ? "bg-primary-soft text-primary" : "text-fg-muted hover:bg-surface-2 hover:text-fg"
                : on ? "bg-surface text-fg shadow-[var(--shadow)] [&>svg]:text-primary" : "text-fg-muted hover:text-fg",
            )}
          >{tab.icon}{tab.label}</button>
        );
      })}
    </div>
  );
}
