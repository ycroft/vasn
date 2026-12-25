import { Fragment } from "react";
import type { BuildProfileCostModelDto } from "../api/types";
import {
  COST_MODEL_BOUNDS,
  type CostModelIntFieldKey,
} from "../engine/buildProfile";
import { type TranslationKey, useI18n } from "../i18n";
import { InfoTip } from "./InfoTip";

export type CostModelRowSpec =
  | {
      kind: "int";
      field: CostModelIntFieldKey;
      labelKey: TranslationKey;
      tipKey: TranslationKey;
    }
  | {
      kind: "ratio";
      numField: CostModelIntFieldKey;
      denField: CostModelIntFieldKey;
      labelKey: TranslationKey;
      tipKey: TranslationKey;
    };

export interface CostModelGroupSpec {
  id: string;
  titleKey: TranslationKey;
  rows: readonly CostModelRowSpec[];
}

export const COST_MODEL_GROUPS: readonly CostModelGroupSpec[] = [
  {
    id: "cold-gate",
    titleKey: "compiler.optCostGroupColdGate",
    rows: [
      {
        kind: "int",
        field: "maxColdUnrollRootFields",
        labelKey: "compiler.optCostMaxColdRootFields",
        tipKey: "compiler.optCostMaxColdRootFieldsTip",
      },
      {
        kind: "int",
        field: "minBitWindowSavedReads",
        labelKey: "compiler.optCostMinSavedReads",
        tipKey: "compiler.optCostMinSavedReadsTip",
      },
      {
        kind: "ratio",
        numField: "minBitWindowCoverageNum",
        denField: "minBitWindowCoverageDen",
        labelKey: "compiler.optCostMinCoverageRatio",
        tipKey: "compiler.optCostMinCoverageRatioTip",
      },
    ],
  },
  {
    id: "bit-sparse",
    titleKey: "compiler.optCostGroupBitSparse",
    rows: [
      {
        kind: "int",
        field: "minSparsePreambleRun",
        labelKey: "compiler.optCostMinSparseRun",
        tipKey: "compiler.optCostMinSparseRunTip",
      },
      {
        kind: "int",
        field: "maxCrossLayerFuseDepth",
        labelKey: "compiler.optCostMaxCrossLayerDepth",
        tipKey: "compiler.optCostMaxCrossLayerDepthTip",
      },
      {
        kind: "int",
        field: "maxHotIocPropagationEntries",
        labelKey: "compiler.optCostMaxHotIocEntries",
        tipKey: "compiler.optCostMaxHotIocEntriesTip",
      },
    ],
  },
  {
    id: "hot-inline-sroa",
    titleKey: "compiler.optCostGroupHotInlineSroa",
    rows: [
      {
        kind: "int",
        field: "maxInlineAlwaysSeqFields",
        labelKey: "compiler.optCostMaxInlineSeq",
        tipKey: "compiler.optCostMaxInlineSeqTip",
      },
      {
        kind: "int",
        field: "maxInlineAlwaysChoiceArms",
        labelKey: "compiler.optCostMaxInlineChoice",
        tipKey: "compiler.optCostMaxInlineChoiceTip",
      },
      {
        kind: "int",
        field: "maxSroaAnalysisDepth",
        labelKey: "compiler.optCostMaxSroaDepth",
        tipKey: "compiler.optCostMaxSroaDepthTip",
      },
      {
        kind: "int",
        field: "maxSroaWrapperDepth",
        labelKey: "compiler.optCostMaxSroaWrapperDepth",
        tipKey: "compiler.optCostMaxSroaWrapperDepthTip",
      },
    ],
  },
  {
    id: "auto-loop-choice",
    titleKey: "compiler.optCostGroupAutoLoopChoice",
    rows: [
      {
        kind: "int",
        field: "maxAutoSeqOfElemFields",
        labelKey: "compiler.optCostMaxAutoSeqOfElemFields",
        tipKey: "compiler.optCostMaxAutoSeqOfElemFieldsTip",
      },
      {
        kind: "int",
        field: "maxAutoSeqOfChildDepth",
        labelKey: "compiler.optCostMaxAutoSeqOfChildDepth",
        tipKey: "compiler.optCostMaxAutoSeqOfChildDepthTip",
      },
      {
        kind: "int",
        field: "maxAutoChoiceArms",
        labelKey: "compiler.optCostMaxAutoChoiceArms",
        tipKey: "compiler.optCostMaxAutoChoiceArmsTip",
      },
      {
        kind: "int",
        field: "maxAutoChoiceArmZeroExtFields",
        labelKey: "compiler.optCostMaxAutoChoiceArmZeroExtFields",
        tipKey: "compiler.optCostMaxAutoChoiceArmZeroExtFieldsTip",
      },
      {
        kind: "int",
        field: "maxAutoFlatContainerChoiceArms",
        labelKey: "compiler.optCostMaxAutoFlatContainerChoiceArms",
        tipKey: "compiler.optCostMaxAutoFlatContainerChoiceArmsTip",
      },
    ],
  },
  {
    id: "auto-root-envelope",
    titleKey: "compiler.optCostGroupAutoRootEnvelope",
    rows: [
      {
        kind: "int",
        field: "maxAutoRootEnvelopeDepth",
        labelKey: "compiler.optCostMaxAutoRootEnvelopeDepth",
        tipKey: "compiler.optCostMaxAutoRootEnvelopeDepthTip",
      },
      {
        kind: "int",
        field: "maxAutoRootStructFields",
        labelKey: "compiler.optCostMaxAutoRootStructFields",
        tipKey: "compiler.optCostMaxAutoRootStructFieldsTip",
      },
      {
        kind: "int",
        field: "maxAutoRootBodyHops",
        labelKey: "compiler.optCostMaxAutoRootBodyHops",
        tipKey: "compiler.optCostMaxAutoRootBodyHopsTip",
      },
      {
        kind: "int",
        field: "maxAutoRootBodyTotalFields",
        labelKey: "compiler.optCostMaxAutoRootBodyTotalFields",
        tipKey: "compiler.optCostMaxAutoRootBodyTotalFieldsTip",
      },
    ],
  },
  {
    id: "auto-inline",
    titleKey: "compiler.optCostGroupAutoInline",
    rows: [
      {
        kind: "int",
        field: "maxAutoInlineSeqFields",
        labelKey: "compiler.optCostMaxAutoInlineSeqFields",
        tipKey: "compiler.optCostMaxAutoInlineSeqFieldsTip",
      },
      {
        kind: "int",
        field: "maxAutoInlineNonUnitFields",
        labelKey: "compiler.optCostMaxAutoInlineNonUnitFields",
        tipKey: "compiler.optCostMaxAutoInlineNonUnitFieldsTip",
      },
      {
        kind: "int",
        field: "maxAutoInlineChoiceArms",
        labelKey: "compiler.optCostMaxAutoInlineChoiceArms",
        tipKey: "compiler.optCostMaxAutoInlineChoiceArmsTip",
      },
    ],
  },
];

export const COST_MODEL_TOTAL_PARAMS = COST_MODEL_GROUPS.reduce(
  (sum, group) => sum + group.rows.length,
  0,
);

function isRowCustomized(
  row: CostModelRowSpec,
  costModel: BuildProfileCostModelDto,
): boolean {
  if (row.kind === "int") {
    return costModel[row.field] !== COST_MODEL_BOUNDS[row.field].default;
  }
  return (
    costModel[row.numField] !== COST_MODEL_BOUNDS[row.numField].default ||
    costModel[row.denField] !== COST_MODEL_BOUNDS[row.denField].default
  );
}

export interface CostModelPanelProps {
  costModel: BuildProfileCostModelDto;
  customCount: number;
  onFieldChange: (field: CostModelIntFieldKey, raw: string) => void;
  onResetFields: (fields: readonly CostModelIntFieldKey[]) => void;
  onResetAll: () => void;
}

export function CostModelPanel({
  costModel,
  customCount,
  onFieldChange,
  onResetFields,
  onResetAll,
}: CostModelPanelProps) {
  const { t } = useI18n();

  return (
    <div className="profile-tab-pane profile-cost-pane">
      <div className="profile-cost-toolbar">
        <div className="profile-cost-toolbar-info">
          {customCount > 0 ? (
            <span className="profile-cost-badge">
              {t("compiler.optCostSummaryCustom", {
                customized: customCount,
                total: COST_MODEL_TOTAL_PARAMS,
              })}
            </span>
          ) : (
            <span className="profile-cost-summary">
              {t("compiler.optCostSummaryDefault", {
                total: COST_MODEL_TOTAL_PARAMS,
              })}
            </span>
          )}
        </div>
        <button
          type="button"
          className="ui-btn xs"
          disabled={customCount === 0}
          onClick={onResetAll}
        >
          {t("compiler.optCostResetBtn")}
        </button>
      </div>

      <div className="profile-cost-table-wrap">
        <table
          className="data-table profile-cost-table"
          aria-label={t("compiler.optCostTitle")}
        >
          <colgroup>
            <col className="col-cost-param" />
            <col className="col-cost-default" />
            <col className="col-cost-range" />
            <col className="col-cost-value" />
            <col className="col-cost-action" />
          </colgroup>
          <thead>
            <tr>
              <th scope="col">{t("compiler.optCostColParam")}</th>
              <th scope="col" className="num-col">
                {t("compiler.optCostColDefault")}
              </th>
              <th scope="col" className="num-col">
                {t("compiler.optCostColRange")}
              </th>
              <th scope="col" className="num-col">
                {t("compiler.optCostColValue")}
              </th>
              <th
                scope="col"
                className="action-col"
                aria-label={t("compiler.optCostResetBtn")}
              />
            </tr>
          </thead>
          <tbody>
            {COST_MODEL_GROUPS.map((group) => {
              const groupCustomCount = group.rows.reduce(
                (acc, row) => acc + (isRowCustomized(row, costModel) ? 1 : 0),
                0,
              );
              return (
                <Fragment key={group.id}>
                  <tr className="profile-cost-group-row">
                    <td colSpan={5}>
                      <div className="profile-cost-group-head">
                        <span className="profile-cost-group-title">
                          {t(group.titleKey)}
                        </span>
                        <span
                          className={`profile-cost-group-count mono ${
                            groupCustomCount > 0 ? "is-customized" : ""
                          }`}
                        >
                          {groupCustomCount > 0
                            ? `${groupCustomCount}/${group.rows.length}`
                            : group.rows.length}
                        </span>
                      </div>
                    </td>
                  </tr>

                  {group.rows.map((row) => {
                    const customized = isRowCustomized(row, costModel);
                    const label = t(row.labelKey);

                    if (row.kind === "ratio") {
                      const numBounds = COST_MODEL_BOUNDS[row.numField];
                      const denBounds = COST_MODEL_BOUNDS[row.denField];
                      const numVal = costModel[row.numField];
                      const denVal = costModel[row.denField];
                      const inputId = `vasn-cost-${row.numField}`;

                      return (
                        <tr
                          key={row.numField}
                          className={`profile-cost-row ${
                            customized ? "is-customized" : ""
                          }`}
                        >
                          <td className="profile-cost-param-cell">
                            <div className="profile-cost-param-wrap">
                              <label
                                className="profile-cost-param-label"
                                htmlFor={inputId}
                                title={label}
                              >
                                {label}
                              </label>
                              <InfoTip
                                title={label}
                                lines={[t(row.tipKey)]}
                                width={340}
                              />
                            </div>
                          </td>
                          <td className="profile-cost-num-cell mono">
                            {numBounds.default}/{denBounds.default}
                          </td>
                          <td
                            className="profile-cost-range-cell mono"
                            title={`${numBounds.min}..${denBounds.max} (num ≤ den)`}
                          >
                            num≤den
                          </td>
                          <td className="profile-cost-val-cell">
                            <span className="profile-cost-ratio">
                              <input
                                id={inputId}
                                type="number"
                                aria-label={t("compiler.optCostRatioNumAria")}
                                className={`ui-input mono profile-cost-input ratio ${
                                  numVal !== numBounds.default
                                    ? "is-customized"
                                    : ""
                                }`}
                                min={numBounds.min}
                                max={denVal}
                                value={numVal}
                                onChange={(e) =>
                                  onFieldChange(row.numField, e.target.value)
                                }
                              />
                              <span className="profile-cost-slash">/</span>
                              <input
                                type="number"
                                aria-label={t("compiler.optCostRatioDenAria")}
                                className={`ui-input mono profile-cost-input ratio ${
                                  denVal !== denBounds.default
                                    ? "is-customized"
                                    : ""
                                }`}
                                min={denBounds.min}
                                max={denBounds.max}
                                value={denVal}
                                onChange={(e) =>
                                  onFieldChange(row.denField, e.target.value)
                                }
                              />
                            </span>
                          </td>
                          <td className="profile-cost-action-cell">
                            {customized && (
                              <button
                                type="button"
                                className="profile-cost-row-reset"
                                title={t("compiler.optCostResetRowTitle", {
                                  name: label,
                                })}
                                aria-label={t("compiler.optCostResetRowTitle", {
                                  name: label,
                                })}
                                onClick={() =>
                                  onResetFields([row.numField, row.denField])
                                }
                              >
                                ↺
                              </button>
                            )}
                          </td>
                        </tr>
                      );
                    }

                    const bounds = COST_MODEL_BOUNDS[row.field];
                    const val = costModel[row.field];
                    const inputId = `vasn-cost-${row.field}`;

                    return (
                      <tr
                        key={row.field}
                        className={`profile-cost-row ${
                          customized ? "is-customized" : ""
                        }`}
                      >
                        <td className="profile-cost-param-cell">
                          <div className="profile-cost-param-wrap">
                            <label
                              className="profile-cost-param-label"
                              htmlFor={inputId}
                              title={label}
                            >
                              {label}
                            </label>
                            <InfoTip
                              title={label}
                              lines={[t(row.tipKey)]}
                              width={340}
                            />
                          </div>
                        </td>
                        <td className="profile-cost-num-cell mono">
                          {bounds.default}
                        </td>
                        <td className="profile-cost-range-cell mono">
                          {bounds.min}..{bounds.max}
                        </td>
                        <td className="profile-cost-val-cell">
                          <input
                            id={inputId}
                            type="number"
                            className={`ui-input mono profile-cost-input ${
                              customized ? "is-customized" : ""
                            }`}
                            min={bounds.min}
                            max={bounds.max}
                            value={val}
                            onChange={(e) =>
                              onFieldChange(row.field, e.target.value)
                            }
                          />
                        </td>
                        <td className="profile-cost-action-cell">
                          {customized && (
                            <button
                              type="button"
                              className="profile-cost-row-reset"
                              title={t("compiler.optCostResetRowTitle", {
                                name: label,
                              })}
                              aria-label={t("compiler.optCostResetRowTitle", {
                                name: label,
                              })}
                              onClick={() => onResetFields([row.field])}
                            >
                              ↺
                            </button>
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </Fragment>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
}
