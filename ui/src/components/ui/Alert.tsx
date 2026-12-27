import { cva, type VariantProps } from 'class-variance-authority';
import type { HTMLAttributes } from 'react';
import { cn } from '@/lib/cn';

const alertVariants = cva(
  'relative grid w-full items-start gap-x-3 gap-y-1 rounded-xl border px-4 py-3 text-sm has-[>svg]:grid-cols-[1rem_1fr] [&>svg]:mt-0.5 [&>svg]:size-4 [&>svg]:shrink-0',
  {
    variants: {
      variant: {
        default: 'border-border bg-surface-subtle text-ink-secondary [&>svg]:text-accent',
        info: 'border-border bg-accent-soft/60 text-ink [&>svg]:text-accent',
        success:
          'border-comfortable-border bg-comfortable-bg text-comfortable-text [&>svg]:text-comfortable-text',
        warning: 'border-tight-border bg-tight-bg text-tight-text [&>svg]:text-tight-text',
        error: 'border-no-fit-border bg-no-fit-bg text-no-fit-text [&>svg]:text-no-fit-text',
      },
    },
    defaultVariants: {
      variant: 'default',
    },
  },
);

export interface AlertProps
  extends HTMLAttributes<HTMLDivElement>,
    VariantProps<typeof alertVariants> {}

export function Alert({ className, variant, ...props }: AlertProps) {
  return <div role={variant === 'error' ? 'alert' : 'status'} className={cn(alertVariants({ variant }), className)} {...props} />;
}
