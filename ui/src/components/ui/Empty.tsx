import type { ReactNode } from 'react';
import transparentDark from '@brand/speedia-router-transparent-dark.svg';
import transparentLight from '@brand/speedia-router-transparent-light.svg';
import { cn } from '@/lib/cn';

export interface EmptyProps {
  title: string;
  description: string;
  action?: ReactNode;
  className?: string;
}

export function Empty({ title, description, action, className }: EmptyProps) {
  return (
    <div
      className={cn(
        'border-border flex flex-col items-center justify-center gap-4 rounded-xl border border-dashed px-6 py-10 text-center text-balance sm:py-12',
        className,
      )}
    >
      <span className="inline-flex size-16 items-center justify-center" aria-hidden="true">
        <img
          src={transparentLight}
          alt=""
          data-theme-when="light"
          className="size-16"
        />
        <img
          src={transparentDark}
          alt=""
          data-theme-when="dark"
          className="size-16"
        />
      </span>
      <div className="space-y-1.5 max-w-md">
        <h3 className="text-ink text-base font-semibold tracking-tight">{title}</h3>
        <p className="text-ink-secondary text-sm leading-relaxed">{description}</p>
      </div>
      {action ? <div className="pt-1">{action}</div> : null}
    </div>
  );
}
