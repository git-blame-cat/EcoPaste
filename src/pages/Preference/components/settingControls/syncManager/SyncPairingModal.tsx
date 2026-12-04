import { Button, Input, Typography } from "antd";
import { QRCodeSVG } from "qrcode.react";
import type { ChangeEvent, FC, RefObject } from "react";
import { useTranslation } from "react-i18next";
import type {
  NearbyJoinAttempt,
  NearbySyncDevice,
  NearbySyncSpace,
  SyncStatus,
} from "@/commands";
import MobileSheet from "@/components/MobileSheet";
import Modal from "@/components/Modal";
import { isAndroid } from "@/utils/is";
import SyncQrScanner, { type SyncQrScannerHandle } from "../SyncQrScanner";
import SyncNearbySpaces from "./SyncNearbySpaces";

interface SyncPairingModalProps {
  joinAttempt: NearbyJoinAttempt | null;
  joinCode: string;
  joinOpen: boolean;
  loading: boolean;
  nearbyLoading: boolean;
  nearbySpaces: NearbySyncSpace[];
  onJoin: () => Promise<void>;
  onJoinCancel: () => void;
  onJoinCodeChange: (event: ChangeEvent<HTMLTextAreaElement>) => void;
  onOpenScanner: () => void;
  onPairingCodeCancel: () => void;
  onRefreshNearby: () => void;
  onRequestNearbyJoin: (
    device: NearbySyncDevice,
    currentSpace: boolean,
  ) => void;
  onScanDetected: (pairingCode: string) => void;
  onUsePairingCode: () => void;
  pairingCode: string;
  pairingCodeOpen: boolean;
  qrScannerRef: RefObject<SyncQrScannerHandle | null>;
  scannerOpen: boolean;
  status: SyncStatus | null;
}

/** 渲染配对码导出弹框及局域网/扫码加入弹框（桌面端 Modal 与移动端 MobileSheet）。 */
const SyncPairingModal: FC<SyncPairingModalProps> = (props) => {
  const {
    joinAttempt,
    joinCode,
    joinOpen,
    loading,
    nearbyLoading,
    nearbySpaces,
    onJoin,
    onJoinCancel,
    onJoinCodeChange,
    onOpenScanner,
    onPairingCodeCancel,
    onRefreshNearby,
    onRequestNearbyJoin,
    onScanDetected,
    onUsePairingCode,
    pairingCode,
    pairingCodeOpen,
    qrScannerRef,
    scannerOpen,
    status,
  } = props;
  const { t } = useTranslation("preferences");

  const handleJoinClick = () => {
    void onJoin();
  };

  if (isAndroid) {
    return (
      <>
        <MobileSheet
          onClose={onPairingCodeCancel}
          open={pairingCodeOpen}
          title={t("sync.pairingCodeTitle")}
        >
          <div className="space-y-3">
            <Typography.Paragraph className="!mb-0 text-ant-secondary text-sm">
              {t("sync.pairingCodeHint")}
            </Typography.Paragraph>
            <div className="flex justify-center overflow-auto rounded-4 border border-ant-border-secondary bg-ant-fill-quaternary p-4">
              <QRCodeSVG
                className="h-auto w-72 max-w-full rounded-2 bg-ant-light-solid p-2"
                level="L"
                marginSize={4}
                size={384}
                title={t("sync.pairingCodeTitle")}
                value={pairingCode}
              />
            </div>
            <div className="space-y-1.5">
              <Typography.Text className="text-xs" type="secondary">
                {t("sync.pairingCodeFallback")}
              </Typography.Text>
              <Input.TextArea
                autoSize={{ maxRows: 6, minRows: 3 }}
                readOnly
                value={pairingCode}
              />
            </div>
          </div>
        </MobileSheet>

        <MobileSheet
          footer={
            scannerOpen ? (
              void 0
            ) : (
              <div className="space-y-2">
                <Button
                  block
                  disabled={joinCode.trim().length === 0}
                  loading={loading}
                  onClick={handleJoinClick}
                  shape="round"
                  size="large"
                  type="primary"
                >
                  {t("sync.actions.join")}
                </Button>
              </div>
            )
          }
          onClose={onJoinCancel}
          open={joinOpen}
          title={t(scannerOpen ? "sync.scanner.title" : "sync.joinTitle")}
        >
          <div className="flex flex-col gap-3.5">
            <SyncNearbySpaces
              joinAttempt={joinAttempt}
              mobile
              nearbyLoading={nearbyLoading}
              nearbySpaces={nearbySpaces}
              onRefresh={onRefreshNearby}
              onRequestJoin={onRequestNearbyJoin}
              status={status}
            />

            {scannerOpen ? (
              <>
                <SyncQrScanner onDetected={onScanDetected} ref={qrScannerRef} />
                <Button
                  block
                  onClick={onUsePairingCode}
                  shape="round"
                  size="large"
                >
                  {t("sync.actions.usePairingCode")}
                </Button>
              </>
            ) : (
              <>
                <Input.TextArea
                  autoSize={{ maxRows: 6, minRows: 3 }}
                  onChange={onJoinCodeChange}
                  placeholder={t("sync.joinPlaceholder")}
                  value={joinCode}
                />
                <Button
                  block
                  icon={<i className="i-lucide:scan-line size-4" />}
                  onClick={onOpenScanner}
                  shape="round"
                  size="large"
                >
                  {t("sync.actions.scanQrCode")}
                </Button>
              </>
            )}
          </div>
        </MobileSheet>
      </>
    );
  }

  return (
    <>
      <Modal
        centered
        footer={null}
        onCancel={onPairingCodeCancel}
        open={pairingCodeOpen}
        title={t("sync.pairingCodeTitle")}
      >
        <Typography.Paragraph>{t("sync.pairingCodeHint")}</Typography.Paragraph>
        <div className="mb-3 flex justify-center overflow-auto rounded-3 bg-ant-container p-3">
          <QRCodeSVG
            className="h-auto w-96 max-w-full"
            level="L"
            marginSize={4}
            size={384}
            title={t("sync.pairingCodeTitle")}
            value={pairingCode}
          />
        </div>
        <Typography.Text className="text-xs" type="secondary">
          {t("sync.pairingCodeFallback")}
        </Typography.Text>
        <Input.TextArea
          autoSize={{ maxRows: 8, minRows: 4 }}
          readOnly
          value={pairingCode}
        />
      </Modal>

      <Modal
        centered
        footer={scannerOpen ? null : void 0}
        okButtonProps={{ disabled: joinCode.trim().length === 0, loading }}
        okText={t("sync.actions.join")}
        onCancel={onJoinCancel}
        onOk={handleJoinClick}
        open={joinOpen}
        title={t(scannerOpen ? "sync.scanner.title" : "sync.joinTitle")}
      >
        <div className="flex flex-col gap-3">
          <SyncNearbySpaces
            joinAttempt={joinAttempt}
            nearbyLoading={nearbyLoading}
            nearbySpaces={nearbySpaces}
            onRefresh={onRefreshNearby}
            onRequestJoin={onRequestNearbyJoin}
            status={status}
          />

          {scannerOpen ? (
            <>
              <SyncQrScanner onDetected={onScanDetected} ref={qrScannerRef} />
              <Button block onClick={onUsePairingCode}>
                {t("sync.actions.usePairingCode")}
              </Button>
            </>
          ) : (
            <Input.TextArea
              autoSize={{ maxRows: 8, minRows: 4 }}
              onChange={onJoinCodeChange}
              placeholder={t("sync.joinPlaceholder")}
              value={joinCode}
            />
          )}
        </div>
      </Modal>
    </>
  );
};

export default SyncPairingModal;
