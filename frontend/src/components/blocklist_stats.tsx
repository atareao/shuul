import React from "react";
import { Flex, Card, Statistic, Typography, Spin } from "antd";
import { loadData } from "@/common/utils";
import type { BlocklistStats } from "@/models/blocklist_source";

// eslint-disable-next-line @typescript-eslint/no-empty-object-type
interface Props {}

interface State {
  loading: boolean;
  error: boolean;
  stats: BlocklistStats | null;
}

export class InnerBlocklistStats extends React.Component<Props, State> {
  constructor(props: Props) {
    super(props);
    this.state = { loading: true, error: false, stats: null };
  }

  componentDidMount = async () => {
    try {
      const res = await loadData<BlocklistStats>("stats/blocklist");
      if (res.status === 200 && res.data != null) {
        this.setState({ loading: false, error: false, stats: res.data });
      } else {
        this.setState({ loading: false, error: true });
      }
    } catch {
      this.setState({ loading: false, error: true });
    }
  };

  render = () => {
    if (this.state.loading) {
      return (
        <Flex justify="center" align="center" style={{ minHeight: 80 }}>
          <Spin />
        </Flex>
      );
    }

    if (this.state.error || this.state.stats == null) {
      return (
        <Card size="small">
          <Typography.Text type="danger">
            Failed to load blocklist stats
          </Typography.Text>
        </Card>
      );
    }

    const { hits_enforce_total, hits_log_only_total, top_sources } =
      this.state.stats;

    return (
      <Flex vertical gap="middle" data-testid="blocklist-stats">
        <Flex gap="middle" wrap>
          <Card size="small" style={{ flex: 1, minWidth: 140 }}>
            <Statistic
              title="Blocklist Enforce Hits"
              value={hits_enforce_total}
              valueStyle={{ color: "#fa541c" }}
            />
          </Card>
          <Card size="small" style={{ flex: 1, minWidth: 140 }}>
            <Statistic
              title="Blocklist Log Only Hits"
              value={hits_log_only_total}
              valueStyle={{ color: "#faad14" }}
            />
          </Card>
        </Flex>
        {top_sources.length > 0 && (
          <Card size="small" title="Top Sources">
            <Flex vertical gap="small">
              {top_sources.map((s) => (
                <Flex key={s.id} justify="space-between" align="center">
                  <Typography.Text>{s.name}</Typography.Text>
                  <Typography.Text strong>{s.count}</Typography.Text>
                </Flex>
              ))}
            </Flex>
          </Card>
        )}
      </Flex>
    );
  };
}

export default function BlocklistStats() {
  return <InnerBlocklistStats />;
}