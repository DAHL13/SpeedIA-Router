import { cn } from '@/lib/cn';

export interface SegmentedOption<T extends string> {
  value: T;
  label: string;
}

export interface SegmentedControlProps<T extends string> {
  value: T;
  options: SegmentedOption<T>[];
  onChange: (value: T) => void;
  ariaLabel: string;
  compact?: boolean;
  className?: string;
}

export function SegmentedControl<T extends string>({
  value,
  options,
  onChange,
  ariaLabel,
  compact = false,
  className,
}: SegmentedControlProps<T>) {
  return (
    <div
      role="group"
      aria-label={ariaLabel}
      className={cn(
        'bg-surface-subtle border-border rounded-lg border',
        compact ? 'inline-flex min-h-9 gap-0.5 p-0.5' : 'grid min-h-10 gap-0.5 p-1',
        !compact && options.length === 2 && 'grid-cols-2',
        !compact && options.length === 3 && 'grid-cols-1 sm:grid-cols-3',
        className,
      )}
    >
      {options.map((opt) => {
        const active = opt.value === value;
        return (
          <button
            key={opt.value}
            type="button"
            aria-pressed={active}
            onClick={() => onChange(opt.value)}
            className={cn(
              'btn-press inline-flex cursor-pointer items-center justify-center rounded-md text-xs transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus',
              compact ? 'min-h-7.5 px-2.5' : 'min-h-8 px-3 py-1.5',
              active
                ? 'coss-segmented-active font-semibold'
                : 'text-ink-secondary hover:text-ink font-medium',
            )}
          >
            {opt.label}
          </button>
        );
      })}
    </div>
  );
}
