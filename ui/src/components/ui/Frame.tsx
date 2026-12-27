import type { HTMLAttributes } from 'react';
import { cn } from '@/lib/cn';

export function Frame({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return <div className={cn('coss-frame-shell relative flex flex-col gap-1', className)} {...props} />;
}

export function FrameHeader({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return <div className={cn('flex flex-col gap-1 px-4 py-3 sm:px-5', className)} {...props} />;
}

export function FrameTitle({ className, ...props }: HTMLAttributes<HTMLHeadingElement>) {
  return (
    <h2
      className={cn('text-ink text-sm font-semibold tracking-[-0.01em] sm:text-base', className)}
      {...props}
    />
  );
}

export function FrameDescription({ className, ...props }: HTMLAttributes<HTMLParagraphElement>) {
  return <p className={cn('text-ink-secondary text-sm leading-relaxed', className)} {...props} />;
}

export function FramePanel({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return <div className={cn('coss-frame-panel relative p-4 sm:p-5', className)} {...props} />;
}

export function FrameFooter({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      className={cn('flex flex-wrap items-center justify-between gap-3 px-4 py-2.5 sm:px-5', className)}
      {...props}
    />
  );
}
