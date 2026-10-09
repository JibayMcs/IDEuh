import { Dynamic } from "solid-js/web";
import type { NodeKind } from "../../lib/api";
import { BadgeCheck, Bell, Bot, Flag, Flask, type IconProps, ListChecks, ScanEye, Telescope, Terminal } from "../Icon";

const KIND_ICON: Record<NodeKind, (p: IconProps) => ReturnType<typeof Bot>> = {
  agent: Bot,
  shell: Terminal,
  human: Flag,
  approval: BadgeCheck,
  check: ListChecks,
  test: Flask,
  review: ScanEye,
  explore: Telescope,
  notify: Bell,
};

/** Icône d'un type de nœud. */
export function KindIcon(props: { kind: NodeKind; size?: number }) {
  return <Dynamic component={KIND_ICON[props.kind]} size={props.size} />;
}
