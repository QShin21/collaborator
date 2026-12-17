import type { SupervisorRef } from "./types";

function pad2(n: number): string {
  return n < 10 ? `0${n}` : String(n);
}

export function formatDuration(ms: number): string {
  const totalSec = Math.max(0, Math.floor((Number.isFinite(ms) ? ms : 0) / 1000));
  if (totalSec < 60) {
    return `${totalSec} 秒`;
  }
  const totalMin = Math.floor(totalSec / 60);
  if (totalMin < 60) {
    const remSec = totalSec % 60;
    return `${totalMin} 分 ${pad2(remSec)} 秒`;
  }
  const hours = Math.floor(totalMin / 60);
  const remMin = totalMin % 60;
  return `${hours} 小时 ${remMin} 分`;
}

export function formatElapsed(ms: number): string {
  return `已 ${formatDuration(ms)}`;
}

export function formatUptime(ms: number): string {
  return `已运行 ${formatDuration(ms)}`;
}

interface DateParts {
  year: number;
  month: number;
  day: number;
  hour: string;
  minute: string;
}

function extractDateParts(ms: number, locale?: string, timeZone?: string): DateParts {
  const date = new Date(ms);
  const resolvedLocale = locale && locale.trim() ? locale : undefined;
  const options: Intl.DateTimeFormatOptions = {
    year: "numeric",
    month: "numeric",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  };
  if (timeZone && timeZone.trim()) {
    options.timeZone = timeZone;
  }

  let formatter: Intl.DateTimeFormat;
  try {
    formatter = new Intl.DateTimeFormat(resolvedLocale ?? "en-US", options);
  } catch {
    // Fall back to system timezone if host supplied an invalid timeZone string.
    delete options.timeZone;
    formatter = new Intl.DateTimeFormat("en-US", options);
  }

  const parts = formatter.formatToParts(date);
  let year = date.getFullYear();
  let month = date.getMonth() + 1;
  let day = date.getDate();
  let hour = pad2(date.getHours());
  let minute = pad2(date.getMinutes());

  for (const part of parts) {
    if (part.type === "year") year = Number(part.value);
    else if (part.type === "month") month = Number(part.value);
    else if (part.type === "day") day = Number(part.value);
    else if (part.type === "hour") hour = part.value === "24" ? "00" : pad2(Number(part.value));
    else if (part.type === "minute") minute = pad2(Number(part.value));
  }
  return { year, month, day, hour, minute };
}

export function formatTime(ms: number, nowMs: number, locale?: string, timeZone?: string): string {
  if (!Number.isFinite(ms)) return "";
  const refMs = Number.isFinite(nowMs) ? nowMs : Date.now();
  const target = extractDateParts(ms, locale, timeZone);
  const now = extractDateParts(refMs, locale, timeZone);
  const hm = `${target.hour}:${target.minute}`;
  if (target.year === now.year && target.month === now.month && target.day === now.day) {
    return hm;
  }
  return `${target.month}月${target.day}日 ${hm}`;
}

export function formatUsd(amount: number): string {
  const safe = Number.isFinite(amount) && amount > 0 ? amount : 0;
  if (safe > 0 && safe < 0.005) {
    return "不到 $0.01";
  }
  return `约 $${safe.toFixed(2)}`;
}

export function formatCap(cap: number): string {
  const safe = Number.isFinite(cap) && cap > 0 ? cap : 0;
  return `上限 $${safe.toFixed(2)}`;
}

export function formatTokens(tokens: number): string {
  const safe = Number.isFinite(tokens) ? Math.max(0, Math.round(tokens)) : 0;
  const formatted = String(safe).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
  return `${formatted} token`;
}

export function verdictLabel(verdict: string | null | undefined): string {
  switch (verdict) {
    case "on_track":
      return "方向正常";
    case "maybe_off":
      return "可能偏离";
    case "off_goal":
      return "已偏离目标";
    case "looping":
      return "原地打转";
    default:
      return "还没有判断";
  }
}

export function formatSupervisorsLine(supervisors: SupervisorRef[] | null | undefined): string {
  const list = Array.isArray(supervisors) ? supervisors.filter((s) => s && typeof s.name === "string" && s.name.length > 0) : [];
  if (list.length === 0) return "";
  if (list.length === 1) return `${list[0].name}（单家监督）`;
  return list.map((s) => s.name).join(" · ");
}

export function seatName(supervisors: SupervisorRef[] | null | undefined, seat: number): string {
  if (Array.isArray(supervisors)) {
    const found = supervisors.find((s) => s && s.seat === seat && typeof s.name === "string" && s.name.length > 0);
    if (found) return found.name;
  }
  return `监督方 ${seat}`;
}

export function errorReasonText(code: string | null | undefined): string {
  switch (code) {
    case "timeout":
      return "连接超时";
    case "auth":
      return "密钥无效";
    case "rate_limit":
      return "请求太频繁";
    case "network":
      return "连不上服务";
    case "refused":
      return "拒绝作答";
    case "budget":
      return "预算已用完";
    default:
      return code ? `失败（${code}）` : "未能回应";
  }
}
