import { cva, type VariantProps } from 'class-variance-authority';
import { LoaderCircle } from 'lucide-react';
import type { ButtonHTMLAttributes } from 'react';
import { cn } from '@/lib/cn';

const buttonVariants = cva(
  'btn-press relative inline-flex shrink-0 cursor-pointer items-center justify-center gap-2 rounded-lg border text-sm font-medium whitespace-nowrap outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-60 [&_svg:not([class*="size-"])]:size-4',
  {
    variants: {
      variant: {
        default:
          'coss-btn-primary border-accent bg-accent text-accent-contrast font-semibold hover:bg-accent-hover',
        outline:
          'coss-btn-outline btn-outline-hover border-border-strong bg-surface-elevated text-ink font-semibold',
        secondary:
          'border-border bg-surface-subtle text-ink font-medium hover:border-border-strong hover:bg-surface',
        danger:
          'border-no-fit-border bg-no-fit-bg text-no-fit-text font-semibold hover:opacity-90',
        ghost:
          'border-transparent bg-transparent text-ink-secondary hover:bg-surface-subtle hover:text-ink',
        link: 'border-transparent bg-transparent px-1 text-accent font-semibold underline underline-offset-4 hover:text-accent-hover',
      },
      size: {
        xs: 'min-h-7 gap-1 rounded-md px-2 text-xs',
        sm: 'min-h-8 gap-1.5 rounded-md px-2.5 text-xs',
        default: 'min-h-10 px-3.5 text-sm',
        lg: 'min-h-11 px-5 text-sm font-semibold',
        icon: 'size-10',
        'icon-sm': 'size-8 rounded-md',
      },
    },
    defaultVariants: {
      variant: 'default',
      size: 'default',
    },
  },
);

export interface ButtonProps
  extends ButtonHTMLAttributes<HTMLButtonElement>,
    VariantProps<typeof buttonVariants> {
  loading?: boolean;
}

export function Button({
  className,
  variant,
  size,
  loading = false,
  disabled,
  children,
  type = 'button',
  ...props
}: ButtonProps) {
  return (
    <button
      type={type}
      disabled={disabled || loading}
      data-loading={loading ? 'true' : undefined}
      className={cn(
        buttonVariants({ variant, size }),
        loading && 'text-transparent',
        className,
      )}
      {...props}
    >
      {children}
      {loading ? (
        <span className="text-current absolute inset-0 inline-flex items-center justify-center">
          <LoaderCircle className="size-4 animate-spin motion-reduce:animate-none" aria-hidden="true" />
        </span>
      ) : null}
    </button>
  );
}
