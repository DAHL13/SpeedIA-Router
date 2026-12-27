import { Radar, ShieldAlert, ShieldCheck } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Alert } from '@/components/ui/Alert';
import { Button } from '@/components/ui/Button';
import { Dialog } from '@/components/ui/Dialog';
import { SegmentedControl } from '@/components/ui/SegmentedControl';
import { api, type DiscoveredLanNode } from '@/lib/api';

type PairingTab = 'manual' | 'token';

interface SasPending {
  pairingSessionId: string;
  sasCode: string;
  peerName: string;
  peerAddr: string;
}

export interface AddPcDialogProps {
  open: boolean;
  lanPort: number;
  onClose: () => void;
  onPaired: (peerName: string) => void;
}

export function AddPcDialog({ open, lanPort, onClose, onPaired }: AddPcDialogProps) {
  const { t } = useTranslation();
  const [tab, setTab] = useState<PairingTab>('manual');
  const [scanning, setScanning] = useState(false);
  const [discovered, setDiscovered] = useState<DiscoveredLanNode[]>([]);
  const [firewallPort, setFirewallPort] = useState(lanPort);
  const [addr, setAddr] = useState('');
  const [code, setCode] = useState('');
  const [cliToken, setCliToken] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [sasPending, setSasPending] = useState<SasPending | null>(null);
  const sasPendingSessionIdRef = useRef<string | null>(null);

  const cancelPendingSasIfAny = useCallback(() => {
    const pendingId = sasPendingSessionIdRef.current;
    if (pendingId !== null) {
      sasPendingSessionIdRef.current = null;
      void api.confirmPairing(pendingId, false).catch(() => {});
    }
  }, []);

  const resetForm = () => {
    setError(null);
    sasPendingSessionIdRef.current = null;
    setSasPending(null);
    setCode('');
    setCliToken('');
  };

  const handleClose = () => {
    cancelPendingSasIfAny();
    resetForm();
    onClose();
  };

  const handleScan = async () => {
    setScanning(true);
    setError(null);
    try {
      const res = await api.startPairing();
      setDiscovered(res.discovered);
      setFirewallPort(res.firewall_port);
    } catch (err) {
      setError(err instanceof Error ? err.message : t('app.genericError'));
    } finally {
      setScanning(false);
    }
  };

  useEffect(() => {
    if (open) {
      setFirewallPort(lanPort);
      void handleScan();
    } else {
      cancelPendingSasIfAny();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  useEffect(() => {
    return () => {
      cancelPendingSasIfAny();
    };
  }, [cancelPendingSasIfAny]);

  const handleStartManual = async () => {
    const cleanAddr = addr.trim();
    const cleanCode = code.trim().toUpperCase();
    if (!cleanAddr || !cleanCode) {
      setError(t('pairing.missingAddrOrCode'));
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      const res = await api.joinPairingManual(cleanAddr, cleanCode);
      if (res.status === 'awaiting_sas' && res.pairing_session_id && res.sas_code) {
        sasPendingSessionIdRef.current = res.pairing_session_id;
        setSasPending({
          pairingSessionId: res.pairing_session_id,
          sasCode: res.sas_code,
          peerName: res.peer_display_name ?? res.peer_node_id ?? cleanAddr,
          peerAddr: res.peer_addr ?? cleanAddr,
        });
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : t('app.genericError'));
    } finally {
      setSubmitting(false);
    }
  };

  const handleConfirmSas = async (approved: boolean) => {
    if (!sasPending) {
      return;
    }
    const sessionId = sasPending.pairingSessionId;
    sasPendingSessionIdRef.current = null;
    setSubmitting(true);
    setError(null);
    try {
      const res = await api.confirmPairing(sessionId, approved);
      if (res.status === 'paired') {
        const name = res.peer?.display_name ?? sasPending.peerName;
        resetForm();
        onPaired(name);
        onClose();
      } else {
        setSasPending(null);
        setError(t('pairing.rejected'));
      }
    } catch (err) {
      setSasPending(null);
      setError(err instanceof Error ? err.message : t('app.genericError'));
    } finally {
      setSubmitting(false);
    }
  };

  const handleJoinToken = async () => {
    const cleanToken = cliToken.trim();
    if (!cleanToken) {
      setError(t('pairing.missingToken'));
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      const res = await api.joinPairingCliToken(cleanToken);
      const name = res.peer?.display_name ?? res.peer?.node_id ?? 'PC';
      resetForm();
      onPaired(name);
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : t('app.genericError'));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Dialog
      open={open}
      onClose={handleClose}
      title={t('pairing.title')}
      description={t('pairing.description')}
      closeLabel={t('pairing.close')}
      footer={
        sasPending ? (
          <>
            <Button
              variant="outline"
              disabled={submitting}
              onClick={() => {
                void handleConfirmSas(false);
              }}
            >
              {t('pairing.sasReject')}
            </Button>
            <Button
              variant="default"
              loading={submitting}
              onClick={() => {
                void handleConfirmSas(true);
              }}
            >
              {t('pairing.sasApprove')}
            </Button>
          </>
        ) : (
          <Button variant="outline" onClick={handleClose}>
            {t('pairing.close')}
          </Button>
        )
      }
    >
      <div className="space-y-5">
        {error ? (
          <Alert variant="error">
            <ShieldAlert aria-hidden="true" focusable="false" />
            <span>{error}</span>
          </Alert>
        ) : null}

        {sasPending ? (
          <div className="space-y-4 text-center">
            <div className="bg-accent-soft text-accent-soft-text border-border mx-auto inline-flex items-center gap-2 rounded-full border px-3 py-1 text-xs font-semibold">
              <ShieldCheck className="size-4" aria-hidden="true" focusable="false" />
              <span>TLS 1.3 Exporter SAS</span>
            </div>
            <h3 className="text-ink text-lg font-bold tracking-tight">{t('pairing.sasTitle')}</h3>
            <p className="text-ink-secondary mx-auto max-w-md text-sm leading-relaxed">
              {t('pairing.sasBody', {
                name: sasPending.peerName,
                addr: sasPending.peerAddr,
              })}
            </p>
            <div className="border-accent bg-surface-subtle mx-auto inline-block rounded-xl border-2 px-6 py-4">
              <code className="text-ink font-mono text-2xl font-bold tracking-[0.2em] select-all">
                {sasPending.sasCode}
              </code>
            </div>
          </div>
        ) : (
          <>
            <SegmentedControl<PairingTab>
              value={tab}
              onChange={(next) => {
                setTab(next);
                setError(null);
              }}
              ariaLabel={t('pairing.title')}
              options={[
                { value: 'manual', label: t('pairing.tabManual') },
                { value: 'token', label: t('pairing.tabToken') },
              ]}
            />

            <Alert variant="info">
              <ShieldAlert aria-hidden="true" focusable="false" />
              <div className="space-y-0.5">
                <p className="text-ink font-semibold">{t('pairing.firewallTitle')}</p>
                <p className="text-ink-secondary text-xs leading-relaxed">
                  {t('pairing.firewallHint', { port: firewallPort })}
                </p>
              </div>
            </Alert>

            {tab === 'manual' ? (
              <div className="space-y-4">
                <div className="border-border bg-surface-subtle space-y-2.5 rounded-xl border p-3.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="text-ink text-xs font-semibold">
                      {t('pairing.discoveredTitle')}
                    </span>
                    <Button
                      variant="outline"
                      size="xs"
                      loading={scanning}
                      onClick={() => {
                        void handleScan();
                      }}
                    >
                      <Radar aria-hidden="true" focusable="false" />
                      <span>{scanning ? t('pairing.scanning') : t('pairing.scanBtn')}</span>
                    </Button>
                  </div>
                  {discovered.length > 0 ? (
                    <div className="space-y-1.5">
                      {discovered.map((node) => {
                        const firstAddr = node.addrs[0] ?? '';
                        return (
                          <button
                            key={node.node_id}
                            type="button"
                            onClick={() => setAddr(firstAddr)}
                            className="border-border bg-surface-elevated hover:border-accent flex w-full cursor-pointer items-center justify-between rounded-lg border px-3 py-2 text-left text-xs transition-colors"
                          >
                            <span className="text-ink font-semibold">{node.display_name}</span>
                            <span className="text-ink-secondary font-mono">{firstAddr}</span>
                          </button>
                        );
                      })}
                    </div>
                  ) : (
                    <p className="text-ink-secondary text-xs leading-relaxed">
                      {t('pairing.noDiscovered')}
                    </p>
                  )}
                </div>

                <div className="grid gap-3 sm:grid-cols-2">
                  <div className="space-y-1.5">
                    <label htmlFor="pairing-addr" className="text-ink block text-sm font-medium">
                      {t('pairing.addrLabel')}
                    </label>
                    <input
                      id="pairing-addr"
                      type="text"
                      value={addr}
                      onChange={(e) => setAddr(e.target.value)}
                      placeholder={t('pairing.addrPlaceholder')}
                      spellCheck={false}
                      className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 font-mono text-sm"
                    />
                  </div>
                  <div className="space-y-1.5">
                    <label htmlFor="pairing-code" className="text-ink block text-sm font-medium">
                      {t('pairing.codeLabel')}
                    </label>
                    <input
                      id="pairing-code"
                      type="text"
                      value={code}
                      onChange={(e) => setCode(e.target.value)}
                      placeholder={t('pairing.codePlaceholder')}
                      spellCheck={false}
                      autoComplete="off"
                      className="coss-control control-field border-border-strong bg-surface-elevated text-ink min-h-10 w-full rounded-lg border px-3 font-mono text-sm uppercase"
                    />
                  </div>
                </div>

                <Button
                  variant="default"
                  loading={submitting}
                  onClick={() => {
                    void handleStartManual();
                  }}
                >
                  {submitting ? t('pairing.connecting') : t('pairing.connectBtn')}
                </Button>
              </div>
            ) : (
              <div className="space-y-3">
                <div className="space-y-1.5">
                  <label htmlFor="pairing-cli-token" className="text-ink block text-sm font-medium">
                    {t('pairing.tokenLabel')}
                  </label>
                  <textarea
                    id="pairing-cli-token"
                    rows={3}
                    value={cliToken}
                    onChange={(e) => setCliToken(e.target.value)}
                    placeholder={t('pairing.tokenPlaceholder')}
                    spellCheck={false}
                    className="coss-control control-field border-border-strong bg-surface-elevated text-ink w-full resize-y rounded-lg border p-3 font-mono text-xs leading-relaxed"
                  />
                  <p className="text-ink-secondary text-xs leading-relaxed">
                    {t('pairing.tokenHelp')}
                  </p>
                </div>
                <Button
                  variant="default"
                  loading={submitting}
                  onClick={() => {
                    void handleJoinToken();
                  }}
                >
                  {t('pairing.pairTokenBtn')}
                </Button>
              </div>
            )}
          </>
        )}
      </div>
    </Dialog>
  );
}
