import { useState, useEffect } from "react";
import {
  Modal,
  Typography,
  Flex,
  Input,
  InputNumber,
  Switch,
  Select,
  Alert,
} from "antd";
import type { DialogMode } from "@/common/types";
import { DialogModes } from "@/common/types";
import type { DialogMessages } from "@/components/dialogs/custom_dialog";
import type {
  BlocklistSource,
  BlocklistMode,
  NewBlocklistSource,
  UpdateBlocklistSource,
} from "@/models/blocklist_source";
import { createSource, updateSource } from "@/api/blocklistApi";

const { Text } = Typography;

interface BlocklistSourceDialogProps {
  dialogMode: DialogMode;
  selectedItem: BlocklistSource | undefined;
  handleCloseDialog: (item?: BlocklistSource | undefined) => void;
  dialogMessages?: DialogMessages;
  t: (key: string) => string;
}

interface FormValues {
  name: string;
  url: string;
  mode: BlocklistMode;
  enabled: boolean;
  refresh_interval_secs: number;
}

const DEFAULT_FORM: FormValues = {
  name: "",
  url: "",
  mode: "enforce",
  enabled: true,
  refresh_interval_secs: 1800,
};

function fromSource(source: BlocklistSource): FormValues {
  return {
    name: source.name,
    url: source.url,
    mode: source.mode,
    enabled: source.enabled,
    refresh_interval_secs: source.refresh_interval_secs,
  };
}

export default function BlocklistSourceDialog({
  dialogMode,
  selectedItem,
  handleCloseDialog,
  dialogMessages,
  t,
}: BlocklistSourceDialogProps) {
  const [formValues, setFormValues] = useState<FormValues>(DEFAULT_FORM);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (dialogMode === DialogModes.CREATE) {
      setFormValues(DEFAULT_FORM);
    } else if (selectedItem) {
      setFormValues(fromSource(selectedItem));
    }
    setError(null);
  }, [selectedItem, dialogMode]);

  const updateField = <K extends keyof FormValues>(
    key: K,
    value: FormValues[K],
  ) => {
    setFormValues((prev) => ({ ...prev, [key]: value }));
  };

  const handleOk = async () => {
    setError(null);

    const name = formValues.name.trim();
    const url = formValues.url.trim();

    if (name.length === 0) {
      setError(t("Name is required"));
      return;
    }
    if (url.length === 0) {
      setError(t("URL is required"));
      return;
    }
    let parsedUrl: URL;
    try {
      parsedUrl = new URL(url);
    } catch {
      setError(t("URL must be a valid http/https URL"));
      return;
    }
    if (parsedUrl.protocol !== "http:" && parsedUrl.protocol !== "https:") {
      setError(t("URL must be a valid http/https URL"));
      return;
    }
    const interval = formValues.refresh_interval_secs;
    if (
      typeof interval !== "number" ||
      Number.isNaN(interval) ||
      interval < 10
    ) {
      setError(t("Refresh interval must be at least 10 seconds"));
      return;
    }

    setLoading(true);

    try {
      if (dialogMode === DialogModes.CREATE) {
        const body: NewBlocklistSource = {
          name,
          url,
          mode: formValues.mode,
          enabled: formValues.enabled,
          refresh_interval_secs: interval,
        };
        const res = await createSource(body);
        if (res.status != null && res.status >= 200 && res.status < 300) {
          handleCloseDialog(res.data as BlocklistSource);
        } else {
          setError(res.message ?? `Error HTTP: ${res.status}`);
        }
      } else if (
        dialogMode === DialogModes.UPDATE &&
        selectedItem !== undefined
      ) {
        const body: UpdateBlocklistSource = {
          name,
          url,
          mode: formValues.mode,
          enabled: formValues.enabled,
          refresh_interval_secs: interval,
        };
        const res = await updateSource(selectedItem.id, body);
        if (res.status != null && res.status >= 200 && res.status < 300) {
          handleCloseDialog(res.data as BlocklistSource);
        } else {
          setError(res.message ?? `Error HTTP: ${res.status}`);
        }
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setLoading(false);
    }
  };

  const handleCancel = () => {
    handleCloseDialog(undefined);
  };

  if (dialogMode !== DialogModes.CREATE && dialogMode !== DialogModes.UPDATE) {
    return null;
  }

  const isCreate = dialogMode === DialogModes.CREATE;
  const title = isCreate
    ? t(dialogMessages?.createTitle ?? "Create Blocklist Source")
    : t(dialogMessages?.updateTitle ?? "Update Blocklist Source");

  return (
    <Modal
      title={title}
      open
      onOk={handleOk}
      onCancel={handleCancel}
      okText={t("Ok")}
      cancelText={t("Cancel")}
      confirmLoading={loading}
      width={560}
    >
      {error && (
        <Alert
          message={error}
          type="error"
          showIcon
          closable
          onClose={() => setError(null)}
          style={{ marginBottom: 16 }}
        />
      )}
      <Flex vertical gap="middle" style={{ paddingTop: 8 }}>
        <Flex align="center" gap="small">
          <Text style={{ width: 180, flexShrink: 0 }}>{t("Name")}</Text>
          <Input
            style={{ width: "100%" }}
            value={formValues.name}
            placeholder={t("Name")}
            onChange={(e) => updateField("name", e.target.value)}
            data-testid="bl-name"
          />
        </Flex>
        <Flex align="center" gap="small">
          <Text style={{ width: 180, flexShrink: 0 }}>{t("URL")}</Text>
          <Input
            style={{ width: "100%" }}
            value={formValues.url}
            placeholder="https://example.com/blocklist.txt"
            onChange={(e) => updateField("url", e.target.value)}
            data-testid="bl-url"
          />
        </Flex>
        <Flex align="center" gap="small">
          <Text style={{ width: 180, flexShrink: 0 }}>{t("Mode")}</Text>
          <Select
            style={{ width: "100%" }}
            value={formValues.mode}
            onChange={(value: BlocklistMode) => updateField("mode", value)}
            options={[
              { value: "enforce", label: "Enforce" },
              { value: "log_only", label: "Log Only" },
            ]}
            data-testid="bl-mode"
          />
        </Flex>
        <Flex align="center" gap="small">
          <Text style={{ width: 180, flexShrink: 0 }}>{t("Enabled")}</Text>
          <Switch
            checked={formValues.enabled}
            onChange={(checked) => updateField("enabled", checked)}
            data-testid="bl-enabled"
          />
        </Flex>
        <Flex align="center" gap="small">
          <Text style={{ width: 180, flexShrink: 0 }}>
            {t("Refresh Interval (s)")}
          </Text>
          <InputNumber
            style={{ width: "100%" }}
            value={formValues.refresh_interval_secs}
            min={10}
            onChange={(value) =>
              updateField("refresh_interval_secs", value ?? 1800)
            }
            data-testid="bl-interval"
          />
        </Flex>
      </Flex>
    </Modal>
  );
}