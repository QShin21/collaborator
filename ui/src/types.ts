export interface HostContext {
  theme?: "light" | "dark" | string;
  locale?: string;
  timeZone?: string;
  styles?: {
    variables?: Record<string, string>;
  };
  containerDimensions?: {
    width?: number;
    height?: number;
    maxWidth?: number;
    maxHeight?: number;
  };
  safeAreaInsets?: {
    top?: number;
    right?: number;
    bottom?: number;
    left?: number;
  };
}

export interface HostCapabilities {
  experimental?: Record<string, unknown>;
  [key: string]: unknown;
}

export interface InitializeResult {
  protocolVersion?: string;
  hostInfo?: Record<string, unknown>;
  hostCapabilities?: HostCapabilities;
  hostContext?: HostContext;
}

export interface ToolError {
  code: string;
  message: string;
}

export type ToolResult<T extends object = Record<string, unknown>> =
  | ({ ok: true } & T)
  | { ok: false; error: ToolError };

export interface SupervisorRef {
  seat: number;
  name: string;
}

export interface BannerItem {
  code?: string;
  seat?: number;
  text?: string;
  action?: string;
  action_label?: string;
}

export interface TopStatus {
  code?: string;
  turn?: number | null;
  at_ms?: number | null;
  text?: string;
}

export interface TopSection {
  verdict?: string | null;
  label?: string;
  turn?: number | null;
  reason?: string | null;
  differs?: boolean;
  from_review?: number | null;
  stale?: boolean;
  status?: TopStatus | null;
  stale_note?: string | null;
}

export interface TrailPoint {
  turn?: number;
  verdict?: string | null;
  reason?: string;
  reviewed?: boolean;
}

export interface DecisionOption {
  label?: string;
  cost?: string;
}

export interface DecisionItem {
  id: number;
  kind?: string;
  question?: string;
  options?: DecisionOption[];
  recommended?: number | null;
  why?: string | null;
  status?: string;
  chosen?: number | null;
  follow?: string | null;
  round_id?: number | null;
  turn?: number | null;
  stale?: boolean;
  created_ms?: number | null;
  decided_ms?: number | null;
}

export interface GoalConstraint {
  text?: string;
  user_confirmed?: boolean;
}

export interface GoalAcceptance {
  id?: string;
  text?: string;
  status?: string;
  evidence?: string | null;
  user_confirmed?: boolean;
}

export interface GoalHistoryEntry {
  text?: string;
  version?: number;
  replaced_turn?: number;
}

export interface GoalData {
  text?: string;
  version?: number;
  user_confirmed?: boolean;
  source_turn?: number;
  constraints?: GoalConstraint[] | null;
  acceptance?: GoalAcceptance[] | null;
  changed_turn?: number | null;
  history?: GoalHistoryEntry[] | null;
}

export interface ProgressItem {
  title?: string;
  status?: string;
  evidence?: string | null;
  turn?: number;
}

export interface ActivityGate {
  phase?: string;
  since_ms?: number | null;
  text?: string;
}

export interface ActivityData {
  running?: boolean;
  doing?: string | null;
  since_ms?: number | null;
  phases?: string[] | null;
  not_started?: number | null;
  gate?: ActivityGate | null;
  working_on?: string | null;
}

export interface DirectionNote {
  seat: number;
  name?: string;
  verdict?: string;
  label?: string;
  reason?: string;
}

export interface DirectionFailed {
  seat: number;
  name?: string;
  code?: string;
  reason?: string;
}

export interface DirectionConcern {
  seat: number;
  name?: string;
  text?: string;
}

export interface DirectionReviewRef {
  round_id: number;
  status?: string;
  kind?: string;
}

export interface DirectionData {
  turn?: number;
  notes?: DirectionNote[] | null;
  failed?: DirectionFailed[] | null;
  differs?: boolean;
  missing?: string[] | null;
  concerns?: DirectionConcern[] | null;
  blocking?: string[] | null;
  review?: DirectionReviewRef | null;
  partial_note?: string | null;
  stale?: boolean;
}

export interface AdviceItem {
  id: number;
  text?: string;
  done_when?: string | null;
  basis?: string | null;
  seats?: number[] | null;
  source?: string | null;
  state?: string;
  stale?: boolean;
  turn?: number | null;
  round_id?: number | null;
  preview?: string;
}

export interface ReworkItem {
  id: number;
  text?: string;
  state?: string;
  stale?: boolean;
  turn?: number | null;
  round_id?: number | null;
}

export interface LastRelayRef {
  round_id: number;
  turn?: number;
  count?: number;
  text?: string;
}

export interface AdviceData {
  items?: AdviceItem[] | null;
  rework?: ReworkItem[] | null;
  last_relay?: LastRelayRef | null;
}

export interface PlanPoint {
  question?: string;
  gpt?: string;
  point_ids?: string[] | null;
  recommendation?: string;
  reason?: string;
}

export interface PlansData {
  state?: string;
  proposal_round?: number | null;
  compare_round?: number | null;
  summary?: string | null;
  points?: PlanPoint[] | null;
}

export interface RoundSummary {
  id: number;
  kind?: string;
  trigger?: string;
  trigger_label?: string;
  turn?: number;
  goal_version?: number;
  status?: string;
  summary?: string;
  question?: string;
  created_ms?: number;
  finished_ms?: number | null;
  /** The message it is about has been edited or withdrawn since. */
  superseded?: boolean;
}

export interface ReviewsData {
  count?: number;
  items?: RoundSummary[] | null;
}

export interface AskAnswerEntry {
  seat: number;
  answer?: {
    answer?: string;
    caveats?: string[] | null;
  } | null;
}

export interface AskMerged {
  answer?: string;
  agree?: boolean;
  differences?: string[] | null;
  caveats?: string[] | null;
}

export interface AskFailedEntry {
  seat: number;
  code?: string;
  name?: string;
  reason?: string;
}

export interface AskPayload {
  question?: string;
  turn?: number;
  answers?: AskAnswerEntry[] | null;
  merged?: AskMerged | null;
  merged_by?: number | null;
  failed?: AskFailedEntry[] | null;
}

export interface AskData {
  round_id?: number;
  question?: string;
  status?: string;
  busy?: boolean;
  note?: string | null;
  asked?: AskPayload | null;
  created_ms?: number;
}

export interface SeatUsage {
  seat: number;
  name?: string;
  tokens?: number;
  cost_usd?: number;
  calls?: number;
}

export interface UsageData {
  thread_usd?: number;
  thread_cap_usd?: number | null;
  today_usd?: number;
  daily_cap_usd?: number | null;
  by_seat?: SeatUsage[] | null;
}

export interface CheckFailedData {
  turn?: number;
  code?: string | null;
  note?: string;
  last_done?: number | null;
}

export interface PanelSnapshot {
  version?: number;
  now_ms?: number;
  setup_complete?: boolean;
  known?: boolean;
  scope?: string;
  scope_note?: string | null;
  title?: string | null;
  supervisors?: SupervisorRef[] | null;
  banners?: BannerItem[] | null;
  top?: TopSection | null;
  trail?: TrailPoint[] | null;
  decisions?: DecisionItem[] | null;
  goal?: GoalData | null;
  goal_version?: number;
  progress?: ProgressItem[] | null;
  activity?: ActivityData | null;
  direction?: DirectionData | null;
  advice?: AdviceData | null;
  plans?: PlansData | null;
  reviews?: ReviewsData | null;
  ask?: AskData | null;
  usage?: UsageData | null;
  check_failed?: CheckFailedData | null;
  held_back?: string | null;
  turns_seen?: number;
  send_from_turn?: number | null;
  events?: number;
  last_event_ms?: number | null;
  paused?: boolean;
  auto_relay?: boolean;
  auto_gate?: boolean;
}

export interface OpenThreadData {
  token: string;
  snapshot: PanelSnapshot;
}

export interface SnapshotData {
  snapshot?: PanelSnapshot;
  unchanged?: boolean;
  version?: number;
}

export interface RoundCall {
  seat: number;
  name?: string;
  kind?: string;
  model?: string;
  ok?: boolean;
  error?: string | null;
  reason?: string | null;
  duration_ms?: number;
  tokens?: number;
  cost_usd?: number;
}

export interface ReviewClaimItem {
  id: string;
  seat: number;
  claim?: {
    text?: string;
    kind?: string;
    severity?: string;
    evidence?: string;
  } | null;
  grounding?: string;
}

export interface ReviewGroupItem {
  topic?: string;
  claim_ids?: string[] | null;
  relation?: string;
  adopted?: string[] | null;
  reason?: string;
}

export interface ReviewNextStep {
  text?: string;
  done_when?: string;
  basis?: string;
}

export interface ReviewDecisionRef {
  question?: string;
}

export interface ReviewSeatBody {
  seat: number;
  review?: {
    summary?: string;
    verdict?: string;
    claims?: Array<{ text?: string; evidence?: string }> | null;
    next_steps?: ReviewNextStep[] | null;
    rework?: string[] | null;
    uncertain?: string[] | null;
  } | null;
}

export interface ReviewDetailFailed {
  seat: number;
  code?: string;
  name?: string;
  reason?: string;
}

export interface ReviewBody {
  turn?: number;
  trigger?: string;
  status?: string;
  synthesized_by?: number | null;
  claims?: ReviewClaimItem[] | null;
  merged?: {
    conclusion?: string;
    verdict?: string;
    groups?: ReviewGroupItem[] | null;
    uncertain?: string[] | null;
    next_steps?: ReviewNextStep[] | null;
    rework?: string[] | null;
    decisions?: ReviewDecisionRef[] | null;
  } | null;
  reviews?: ReviewSeatBody[] | null;
  failed?: ReviewDetailFailed[] | null;
}

export interface CompareEntryItem {
  id: string;
  seat: number;
  point?: {
    question?: string;
    choice?: string;
    why?: string;
    alternatives?: string;
  } | null;
}

export interface ProposalPoint {
  question?: string;
  choice?: string;
  why?: string;
  alternatives?: string;
}

export interface SeatProposal {
  seat: number;
  proposal?: {
    approach?: string;
    points?: ProposalPoint[] | null;
    steps?: string[] | null;
    risks?: string[] | null;
    acceptance?: string[] | null;
    questions?: string[] | null;
  } | null;
}

export interface RoundDetailPayload {
  review?: ReviewBody | null;
  compared?: {
    turn?: number;
    points?: PlanPoint[] | null;
    entries?: CompareEntryItem[] | null;
    by?: number | null;
  } | null;
  proposals?: SeatProposal[] | null;
  failed?: ReviewDetailFailed[] | null;
  text?: string | null;
  blocking?: string[] | null;
  count?: number;
}

export interface RoundWithDetail extends RoundSummary {
  detail?: RoundDetailPayload | null;
}

export interface ReviewDetailData {
  round?: RoundWithDetail;
  calls?: RoundCall[] | null;
  supervisors?: SupervisorRef[] | null;
}

export interface ReviewListData {
  items?: RoundSummary[] | null;
  more?: boolean;
}

export interface DecideData {
  status?: string;
  text?: string;
}

export interface DeliverData {
  text?: string;
  state?: string | null;
}

export interface EditGoalData {
  goal_version?: number;
}

export interface AskAcceptedData {
  round_id?: number;
}

export interface ConveneData {
  round_id?: number;
  message?: string;
}

export interface PauseData {
  paused?: boolean;
}

export interface ClearDataResult {
  cleared?: string;
}

export interface SupervisorSettings {
  seat: number;
  kind?: string;
  kind_label?: string;
  base_url?: string;
  host?: string;
  official?: boolean;
  shares_seat1_connection?: boolean;
  proxy?: string | null;
  has_key?: boolean;
  fast_model?: string | null;
  strong_model?: string | null;
  consented_host?: string | null;
  name?: string;
  state?: string;
  recommended?: { fast?: string | null; strong?: string | null } | null;
}

export interface PriceOverride {
  model: string;
  input_per_mtok: number;
  output_per_mtok: number;
}

export interface PriceTableRow {
  model: string;
  input_per_mtok: number;
  output_per_mtok: number;
  known?: boolean;
  note?: string | null;
}

export interface SettingsView {
  setup_complete?: boolean;
  consent?: {
    agreed?: boolean;
    agreed_at_ms?: number | null;
    include_existing_threads?: boolean;
  } | null;
  supervisors?: SupervisorSettings[] | null;
  same_strong_model?: boolean;
  intensity?: string;
  auto_relay?: boolean;
  auto_gate?: boolean;
  notify_every_relay?: boolean;
  daily_budget_usd?: number | null;
  thread_budget_usd?: number | null;
  excluded_dirs?: string[] | null;
  retention_days?: number;
  autostart?: boolean;
  prices?: PriceOverride[] | null;
  price_table?: PriceTableRow[] | null;
  periodic_review_turns?: number;
}

export interface RecentThread {
  title?: string | null;
  cwd?: string | null;
  last_event_ms?: number | null;
  cost_usd?: number;
  paused?: boolean;
  verdict?: string | null;
  verdict_label?: string;
}

export interface BudgetSummary {
  today_usd?: number;
  daily_cap_usd?: number | null;
  used_up?: boolean;
}

export interface HomeOverviewData {
  page?: string;
  now_ms?: number;
  setup_complete?: boolean;
  settings?: SettingsView;
  threads?: RecentThread[] | null;
  budget?: BudgetSummary | null;
  last_event_ms?: number | null;
}

export interface SettingsReadData {
  settings?: SettingsView;
}

export interface SettingsUpdateData {
  settings?: SettingsView;
  saved?: boolean;
}

export interface ModelItem {
  id: string;
  display_name?: string | null;
  context_tokens?: number | null;
  max_output_tokens?: number | null;
  deprecated?: boolean;
}

export interface ModelsData {
  seat: number;
  count?: number;
  status?: string;
  models?: ModelItem[] | null;
  recommended?: { fast?: string | null; strong?: string | null } | null;
}

export interface OpenSettingsData {
  opened?: boolean;
}

export interface HooksHealth {
  ok?: boolean;
  total?: number;
  trusted?: number;
  reason?: string | null;
}

export interface ConnectionHealth {
  seat: number;
  name?: string;
  ok?: boolean;
  status?: string;
  code?: string | null;
}

export interface HealthData {
  app_version?: string;
  protocol?: number;
  pid?: number;
  started_ms?: number;
  now_ms?: number;
  data_dir?: string;
  database?: { threads?: number; bytes?: number; schema?: number } | null;
  pending_events?: number;
  last_event_ms?: number | null;
  host?: {
    codex_path?: string | null;
    codex_home?: string | null;
    client_version?: string | null;
  } | null;
  setup_complete?: boolean;
  supervisors?: Array<{ seat: number; name?: string; ready?: boolean; has_key?: boolean }> | null;
  history?: { ok?: boolean; code?: string | null; reason?: string | null } | null;
  budget?: BudgetSummary | null;
  hooks?: HooksHealth | null;
  connections?: ConnectionHealth[] | null;
}

export interface SettingsPatch {
  consent?: { agree?: boolean; include_existing_threads?: boolean };
  consent_seat?: number;
  supervisors?: Array<{ seat: number; fast_model?: string | null; strong_model?: string | null }>;
  intensity?: string;
  auto_relay?: boolean;
  auto_gate?: boolean;
  notify_every_relay?: boolean;
  autostart?: boolean;
  daily_budget_usd?: number | string | null;
  thread_budget_usd?: number | string | null;
  excluded_dirs?: string[];
  backfill_excluded?: boolean;
  retention_days?: number;
  prices?: PriceOverride[];
}
