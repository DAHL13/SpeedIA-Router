import { cva, type VariantProps } from 'class-variance-authority';
import { AlertTriangle, CheckCircle2, XCircle } from 'lucide-react';
import type { HTMLAttributes } from 'react';
import { cn } from '@/lib/cn';

const badgeVariants = cva(
  'inline-flex max-w-full shrink-0 items-center justify-center gap-1 rounded-md border border-transparent font-semibold [&_svg:not([class*="size-"])]:size-3.5',
  {
    variants: {
      variant: {
        default: 'bg-accent text-accent-contrast',
        info: 'bg-accent-soft text-accent-soft-text border-border-subtle',
        secondary: 'border-border bg-surface-subtle text-ink-secondary font-medium',
        outline: 'border-border bg-surface-elevated text-ink font-medium',
        success: 'bg-comfortable-bg border-comfortable-border text-comfortable-text',
        warning: 'bg-tight-bg border-tight-border text-tight-text',
        error: 'bg-no-fit-bg border-no-fit-border text-no-fit-text',
      },
      size: {
        sm: 'min-h-5 px-1.5 py-0.5 text-xs',
        default: 'min-h-6 px-2 py-0.5 text-xs',
        lg: 'min-h-7 px-2.5 py-1 text-xs',
      },
    },
    defaultVariants: {
      variant: 'default',
      size: 'default',
    },
  },
);

export interface BadgeProps
  extends HTMLAttributes<HTMLSpanElement>,
    VariantProps<typeof badgeVariants> {}

export function Badge({ className, variant, size, ...props }: BadgeProps) {
  return <span className={cn(badgeVariants({ variant, size }), className)} {...props} />;
}

export type TrafficTone = 'success' | 'warning' | 'error';

export interface TrafficLightBadgeProps extends HTMLAttributes<HTMLSpanElement> {
  tone: TrafficTone;
  label: string;
  size?: 'sm' | 'default' | 'lg';
}

/** Accessible traffic-light badge combining color + geometric icon + explicit text (WCAG 1.4.1). */
export function TrafficLightBadge({
  tone,
  label,
  size = 'default',
  className,
  ...props
}: TrafficLightBadgeProps) {
  const Icon =
    tone === 'success' ? CheckCircle2 : tone === 'warning' ? AlertTriangle : XCircle;
  return (
    <Badge variant={tone} size={size} className={className} {...props}>
      <Icon aria-hidden="true" focusable="false" />
      <span>{label}</span>
    </Badge>
  );
}
