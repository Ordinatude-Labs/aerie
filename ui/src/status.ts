/** One line of the status card. */
export interface StatusLine {
  label: string
  value: string
}

/** The facts that the Phase 0 interface shows. */
export const phaseStatus: StatusLine[] = [
  { label: 'Release', value: 'Pre-release' },
  { label: 'Phase', value: 'Phase 0, foundation' },
  { label: 'Owner model', value: 'Single owner, many machines' },
  { label: 'Transport', value: 'Outbound WSS, no inbound port' },
]
