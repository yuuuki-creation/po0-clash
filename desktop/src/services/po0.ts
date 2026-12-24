import { invoke } from '@tauri-apps/api/core'

export type WhitelistKind = 'po0' | 'ggy' | 'ggyQuery' | 'ggyTraffic'

export interface TrafficUsage {
  unlimited: boolean
  usedGb?: number | null
  totalGb?: number | null
  remainingGb?: number | null
}

export interface WhitelistEntryStatus {
  id: string
  name: string
  label: string
  kind: WhitelistKind
  slot?: number | null
  intervalSecs: number
  ok?: boolean | null
  ip?: string | null
  message?: string | null
  updatedAt?: number | null
  traffic?: TrafficUsage | null
}

export interface WhitelistSnapshot {
  enabled: boolean
  entries: WhitelistEntryStatus[]
}

export interface ManualNodeItem {
  index: number
  name: string
  protocol: string
  link: string
}

export const getPo0Whitelist = () =>
  invoke<WhitelistSnapshot>('po0_get_whitelist')

export const setPo0WhitelistEnabled = (enabled: boolean) =>
  invoke<WhitelistSnapshot>('po0_set_whitelist_enabled', { enabled })

export const addPo0WhitelistEntry = (params: {
  name: string
  value: string
  kind?: WhitelistKind | null
  slot?: number | null
  intervalSecs?: number | null
}) =>
  invoke<WhitelistSnapshot>('po0_add_whitelist_entry', {
    name: params.name,
    value: params.value,
    kind: params.kind ?? null,
    slot: params.slot ?? null,
    intervalSecs: params.intervalSecs ?? null,
  })

export const removePo0WhitelistEntry = (id: string) =>
  invoke<WhitelistSnapshot>('po0_remove_whitelist_entry', { id })

export const pollPo0WhitelistNow = () =>
  invoke<WhitelistSnapshot>('po0_poll_whitelist_now')

export const listManualNodes = () =>
  invoke<ManualNodeItem[]>('po0_list_manual_nodes')

export const importManualNodes = (text: string, switchToManual: boolean) =>
  invoke<ManualNodeItem[]>('po0_import_manual_nodes', {
    text,
    switchToManual,
  })

export const renameManualNode = (index: number, name: string) =>
  invoke<ManualNodeItem[]>('po0_rename_manual_node', { index, name })

export const deleteManualNode = (index: number) =>
  invoke<ManualNodeItem[]>('po0_delete_manual_node', { index })
