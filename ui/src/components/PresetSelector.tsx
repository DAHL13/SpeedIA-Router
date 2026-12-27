import { useTranslation } from 'react-i18next';
import { Frame, FrameDescription, FrameHeader, FramePanel, FrameTitle } from '@/components/ui/Frame';
import { SegmentedControl } from '@/components/ui/SegmentedControl';
import type { NodeCardView, RoutingPreset } from '@/lib/api';

export interface PresetSelectorProps {
  preset: RoutingPreset;
  preferredNodeId: string | null;
  nodes: NodeCardView[];
  saving?: boolean;
  onChange: (preset: RoutingPreset, preferredNodeId: string | null) => void;
}

export function PresetSelector({
  preset,
  preferredNodeId,
  nodes,
  saving = false,
  onChange,
}: PresetSelectorProps) {
  const { t } = useTranslation();

  const selectableNodes = nodes.filter((n) => n.peer_status !== 'revoked');

  const handlePresetChange = (next: RoutingPreset) => {
    const nextPreferred =
      next === 'preferred_node'
        ? (preferredNodeId ?? selectableNodes[0]?.node_id ?? null)
        : preferredNodeId;
    onChange(next, nextPreferred);
  };

  return (
    <Frame>
      <FrameHeader>
        <FrameTitle>{t('presets.title')}</FrameTitle>
        <FrameDescription>{t('presets.description')}</FrameDescription>
      </FrameHeader>
      <FramePanel className="space-y-4">
        <SegmentedControl<RoutingPreset>
          value={preset}
          ariaLabel={t('presets.title')}
          onChange={handlePresetChange}
          options={[
            { value: 'balanced', label: t('presets.balanced.label') },
            { value: 'fastest', label: t('presets.fastest.label') },
            { value: 'preferred_node', label: t('presets.preferred_node.label') },
          ]}
        />

        <p className="text-ink-secondary text-sm leading-relaxed">
          {t(`presets.${preset}.description`)}
        </p>

        {preset === 'preferred_node' ? (
          <div className="border-border-subtle space-y-1.5 border-t pt-4">
            <label htmlFor="preferred-node-select" className="text-ink block text-sm font-medium">
              {t('presets.preferredNodeLabel')}
            </label>
            <select
              id="preferred-node-select"
              disabled={saving}
              value={preferredNodeId ?? ''}
              onChange={(e) => onChange('preferred_node', e.target.value || null)}
              className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full cursor-pointer rounded-lg border px-3 py-2 text-sm sm:max-w-sm"
            >
              <option value="">{t('presets.preferredNodePlaceholder')}</option>
              {selectableNodes.map((node) => (
                <option key={node.node_id} value={node.node_id}>
                  {node.display_name} ({node.node_id})
                </option>
              ))}
            </select>
          </div>
        ) : null}
      </FramePanel>
    </Frame>
  );
}
