import react from "react";
import { useNavigate } from "react-router";
import type { NavigateFunction } from "react-router";
import { useTranslation } from "react-i18next";
import { Flex, Typography, Avatar, Card } from "antd";

import { loadData } from "@/common/utils";
import { TITLE } from "@/constants";
import Logo from "@/assets/logo.svg";
import BlocklistStats from "@/components/blocklist_stats";
import type Rule from "@/models/rule";
import type { RuleTemplate, TemplatesResponse } from "@/models/template";

/** Firma exacta de la función de traducción devuelta por `useTranslation`. */
type Translate = ReturnType<typeof useTranslation>["t"];

/** Respuesta del endpoint `rules/info/all`. */
interface RuleCounts {
  total: number;
  active: number;
}

interface Props {
  navigate: NavigateFunction;
  t: Translate;
}

interface State {
  loading: boolean;
  total_rules: number;
  total_active_rules: number;
  total_requests: number;
  total_filtered_requests: number;
  total_active_bans: number;
  // Security Checklist
  mustHaveTemplates: RuleTemplate[];
  appliedMustHave: Set<string>;
  rules: Rule[];
}

export class InnerPage extends react.Component<Props, State> {
  constructor(props: Props) {
    super(props);
    this.state = {
      loading: true,
      total_rules: 0,
      total_active_rules: 0,
      total_requests: 0,
      total_filtered_requests: 0,
      total_active_bans: 0,
      mustHaveTemplates: [],
      appliedMustHave: new Set(),
      rules: [],
    };
  }
  componentDidMount = async () => {
    const [
      rules_info_res,
      total_requests_res,
      total_filtered_requests_res,
      total_active_bans_res,
      templates_res,
      rules_res,
    ] = await Promise.all([
      loadData<RuleCounts>("rules/info/all"),
      loadData<number>("stats/info", new Map([["option", "total"]])),
      loadData<number>("stats/info", new Map([["option", "filtered"]])),
      loadData<number>("bans/info", new Map()),
      loadData<TemplatesResponse>("templates"),
      loadData<Rule[]>("rules"),
    ]);
    console.log(
      "Totals loaded:",
      rules_info_res,
      total_requests_res,
      total_filtered_requests_res,
      total_active_bans_res,
    );

    // Process security checklist data
    let mustHaveTemplates: RuleTemplate[] = [];
    const appliedMustHave = new Set<string>();
    let rules: Rule[] = [];

    if (templates_res.status === 200 && templates_res.data) {
      const data = templates_res.data;
      mustHaveTemplates = [...data.waf, ...data.jail].filter(
        (template) => template.must_have,
      );
    }

    if (rules_res.status === 200 && rules_res.data) {
      rules = rules_res.data;
      // Check which must-have templates are already applied
      for (const t of mustHaveTemplates) {
        const isApplied = rules.some(
          (r) => r.name && (r.name.includes(t.name) || t.name.includes(r.name)),
        );
        if (isApplied) {
          appliedMustHave.add(t.name);
        }
      }
    }

    this.setState({
      loading: false,
      total_rules:
        rules_info_res.status === 200
          ? (rules_info_res.data as RuleCounts).total
          : 0,
      total_active_rules:
        rules_info_res.status === 200
          ? (rules_info_res.data as RuleCounts).active
          : 0,
      total_requests:
        total_requests_res.status === 200
          ? (total_requests_res.data as number)
          : 0,
      total_filtered_requests:
        total_filtered_requests_res.status === 200
          ? (total_filtered_requests_res.data as number)
          : 0,
      total_active_bans:
        total_active_bans_res.status === 200
          ? (total_active_bans_res.data as number)
          : 0,
      mustHaveTemplates,
      appliedMustHave,
      rules,
    });
  };

  render = () => {
    const { mustHaveTemplates, appliedMustHave } = this.state;
    const totalCount = mustHaveTemplates.length;
    const appliedCount = mustHaveTemplates.filter((t) =>
      appliedMustHave.has(t.name),
    ).length;

    return (
      <Flex
        vertical
        justify="center"
        align="center"
        gap="middle"
        style={{ height: "100vh" }}
      >
        <Card loading={this.state.loading} style={{ minWidth: 600 }}>
          <Card.Meta
            avatar={<Avatar src={Logo} />}
            title={
              <Typography.Title level={3} style={{ margin: 0 }}>
                {TITLE}
              </Typography.Title>
            }
            description={
              <>
                <Typography.Title
                  level={4}
                  style={{ margin: 5, cursor: "pointer" }}
                  onClick={() => this.props.navigate("/admin/rules")}
                >
                  {`${this.props.t("Total of rules")}: ${this.state.total_rules}`}
                </Typography.Title>
                <Typography.Title
                  level={4}
                  style={{ margin: 5, cursor: "pointer" }}
                  onClick={() => this.props.navigate("/admin/rules")}
                >
                  {`${this.props.t("Total of active rules")}: ${this.state.total_active_rules}`}
                </Typography.Title>
                <Typography.Title level={4} style={{ margin: 5 }}>
                  {`${this.props.t("Total of requests")}: ${this.state.total_requests}`}
                </Typography.Title>
                <Typography.Title level={4} style={{ margin: 5 }}>
                  {`${this.props.t("Total of filtered requests")}: ${this.state.total_filtered_requests}`}
                </Typography.Title>
                <Typography.Title
                  level={4}
                  style={{ margin: 5, cursor: "pointer" }}
                  onClick={() => this.props.navigate("/admin/bans")}
                >
                  {`${this.props.t("Active bans")}: ${this.state.total_active_bans}`}
                </Typography.Title>
                <Typography.Title
                  level={4}
                  style={{ margin: 5, cursor: "pointer" }}
                  onClick={() => this.props.navigate("/admin/templates")}
                >
                  {`🔴 ${this.props.t("Security Checklist")}: ${appliedCount}/${totalCount}`}
                </Typography.Title>
              </>
            }
          />
        </Card>
        <Card style={{ minWidth: 600, marginTop: 16 }}>
          <Typography.Title level={5} style={{ marginTop: 0 }}>
            {this.props.t("Blocklist Metrics")}
          </Typography.Title>
          <BlocklistStats />
        </Card>
      </Flex>
    );
  };
}

export default function DashboardPage() {
  const navigate = useNavigate();
  const { t } = useTranslation();
  return <InnerPage navigate={navigate} t={t} />;
}
