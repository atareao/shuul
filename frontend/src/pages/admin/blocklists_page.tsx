import React from "react";
import { useTranslation } from "react-i18next";
import { Button, Space, Tag, Tooltip, message, Modal } from "antd";
import {
  EditFilled,
  DeleteFilled,
  PlusOutlined,
  SyncOutlined,
} from "@ant-design/icons";
import CustomTable from "@/components/custom_table";
import type { FieldDefinition } from "@/common/types";
import type { DialogMessages } from "@/components/dialogs/custom_dialog";
import type {
  BlocklistSource,
  BlocklistStatus,
} from "@/models/blocklist_source";
import { refreshSource, deleteSource } from "@/api/blocklistApi";
import BlocklistSourceDialog from "@/components/dialogs/blocklist_source_dialog";

const TITLE = "Blocklists";
const ENDPOINT = "blocklist-sources";

const STATUS_OPTIONS: Record<BlocklistStatus, { color: string; label: string }> = {
  healthy: { color: "green", label: "Healthy" },
  failed: { color: "red", label: "Failed" },
  unknown: { color: "default", label: "Unknown" },
};

const FIELDS: FieldDefinition<BlocklistSource>[] = [
  {
    key: "id",
    label: "Id",
    type: "number",
    value: 0,
    width: 60,
    visible: true,
    fixed: "left",
    sortKey: "id",
  },
  {
    key: "name",
    label: "Name",
    type: "string",
    value: "",
    width: 150,
    visible: true,
    sortKey: "name",
    filterKey: "name",
  },
  {
    key: "url",
    label: "URL",
    type: "string",
    value: "",
    width: 250,
    visible: true,
    sortKey: "url",
    render: (_: unknown, record: BlocklistSource) => (
      <Tooltip title={record.url}>
        <span>{record.url}</span>
      </Tooltip>
    ),
  },
  {
    key: "mode",
    label: "Mode",
    type: "tag",
    value: "enforce",
    width: 90,
    visible: true,
    sortKey: "mode",
    options: [
      { value: "enforce", label: "Enforce", color: "red" },
      { value: "log_only", label: "Log Only", color: "orange" },
    ],
  },
  {
    key: "enabled",
    label: "Enabled",
    type: "boolean",
    value: true,
    width: 80,
    visible: true,
  },
  {
    key: "entry_count",
    label: "Entries",
    type: "number",
    value: 0,
    width: 80,
    visible: true,
    sortKey: "entry_count",
  },
  {
    key: "status",
    label: "Status",
    type: "tag",
    value: "unknown",
    width: 90,
    visible: true,
    options: [
      { value: "healthy", label: "Healthy", color: "green" },
      { value: "failed", label: "Failed", color: "red" },
      { value: "unknown", label: "Unknown", color: "default" },
    ],
    render: (_: unknown, record: BlocklistSource) => {
      const opt = STATUS_OPTIONS[record.status] ?? STATUS_OPTIONS.unknown;
      const tooltipText =
        record.last_error != null ? record.last_error : opt.label;
      return (
        <Tooltip title={tooltipText}>
          <Tag color={opt.color}>{opt.label}</Tag>
        </Tooltip>
      );
    },
  },
  {
    key: "last_refresh_at",
    label: "Last Refresh",
    type: "string",
    value: "",
    width: 160,
    visible: true,
    sortKey: "last_refresh_at",
    render: (_: unknown, record: BlocklistSource) =>
      record.last_refresh_at != null
        ? new Date(record.last_refresh_at).toLocaleString()
        : "—",
  },
];

const DIALOG_MESSAGES: DialogMessages = {
  createTitle: "Create Blocklist Source",
  readTitle: "View Blocklist Source",
  updateTitle: "Update Blocklist Source",
  deleteTitle: "Delete Blocklist Source",
  confirmDeleteMessage: (id: number | string) =>
    `Are you sure you want to delete blocklist source "${id}"?`,
};

interface Props {
  t: (key: string) => string;
}

export class InnerPage extends React.Component<
  Props,
  { refreshCounter: number }
> {
  constructor(props: Props) {
    super(props);
    this.state = { refreshCounter: 0 };
  }

  private handleRefresh = async (item: BlocklistSource) => {
    const hide = message.loading(this.props.t("Refreshing..."), 0);
    try {
      const res = await refreshSource(item.id);

      // El backend responde 200 aunque el fetch del feed haya fallado: en ese
      // caso `data.status === "failed"` y NO se debe reportar como éxito.
      if (res.data?.status === "failed") {
        message.warning(
          res.data.last_error ?? res.message ?? this.props.t("Refresh failed"),
        );
      } else if (
        res.status != null &&
        res.status >= 200 &&
        res.status < 300
      ) {
        message.success(this.props.t("Refresh triggered"));
      } else {
        message.error(res.message ?? `Error HTTP: ${res.status}`);
      }
    } catch (e) {
      message.error(e instanceof Error ? e.message : String(e));
    } finally {
      hide();
      // Recargar la tabla pase lo que pase, para reflejar el nuevo estado.
      this.setState((prev) => ({ refreshCounter: prev.refreshCounter + 1 }));
    }
  };

  private handleDelete = (item: BlocklistSource) => {
    Modal.confirm({
      title: this.props.t("Delete Blocklist Source"),
      content: this.props.t(
        DIALOG_MESSAGES.confirmDeleteMessage(item.name),
      ),
      okText: this.props.t("Ok"),
      cancelText: this.props.t("Cancel"),
      okButtonProps: { danger: true },
      onOk: async () => {
        try {
          const res = await deleteSource(item.id);
          if (res.status != null && res.status >= 200 && res.status < 300) {
            message.success(this.props.t("Source deleted"));
            this.setState((prev) => ({
              refreshCounter: prev.refreshCounter + 1,
            }));
          } else {
            message.error(res.message ?? `Error HTTP: ${res.status}`);
          }
        } catch (e) {
          message.error(e instanceof Error ? e.message : String(e));
        }
      },
    });
  };

  private renderHeaderAction = (onCreate: () => void) => (
    <Button
      type="primary"
      onClick={onCreate}
      icon={<PlusOutlined />}
      aria-label={this.props.t("Add Source")}
    >
      {this.props.t("Add Source")}
    </Button>
  );

  private renderActionColumn = (
    item: BlocklistSource,
    onEdit: (item: BlocklistSource) => void,
  ) => (
    <Space size="small">
      <Button
        onClick={() => this.handleRefresh(item)}
        title={this.props.t("Refresh")}
        aria-label={this.props.t("Refresh")}
        icon={<SyncOutlined />}
        size="small"
      />
      <Button
        onClick={() => onEdit(item)}
        title={this.props.t("Edit")}
        aria-label={this.props.t("Edit")}
        icon={<EditFilled />}
        size="small"
      />
      <Button
        onClick={() => this.handleDelete(item)}
        title={this.props.t("Delete")}
        aria-label={this.props.t("Delete")}
        icon={<DeleteFilled />}
        danger
        size="small"
      />
    </Space>
  );

  render = () => {
    const params = new Map<string, string>();
    if (this.state.refreshCounter > 0) {
      params.set("_t", this.state.refreshCounter.toString());
    }

    return (
      <CustomTable<BlocklistSource>
        title={TITLE}
        endpoint={ENDPOINT}
        fields={FIELDS}
        params={params}
        dialogMessages={DIALOG_MESSAGES}
        t={this.props.t}
        hasActions={true}
        defaultSortField="id"
        renderHeaderAction={this.renderHeaderAction}
        renderActionColumn={this.renderActionColumn}
        dialogRenderer={(params) => (
          <BlocklistSourceDialog
            dialogMode={params.dialogMode}
            selectedItem={params.selectedItem}
            handleCloseDialog={params.handleCloseDialog}
            dialogMessages={params.dialogMessages}
            t={this.props.t}
          />
        )}
      />
    );
  };
}

export default function Page() {
  const { t } = useTranslation();
  return <InnerPage t={t} />;
}