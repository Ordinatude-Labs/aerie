/**
 * The alerts the security centre shows.
 *
 * An alert is not a new record. It is a fact the read surface already answers,
 * raised to the top of the page because it needs a person: a held fleet, a
 * quarantined machine, a machine stopped on its own, a machine with no integrity
 * baseline, or a job the gate refused. Keeping the derivation here, in one
 * function, means the page cannot decide an alert differently from a test, and
 * the hub gains no write route.
 */

import type { AdminAuditRow, AdminJob, AdminMachine, AdminStatus } from '../api/admin'

/** How much a fact needs a person. */
export type AlertSeverity = 'critical' | 'warning' | 'info'

/** One thing that needs a person. */
export interface SecurityAlert {
  /** A stable key for the list. */
  id: string
  severity: AlertSeverity
  title: string
  detail: string
  machine: string | null
  when: number | null
}

const ORDER: Record<AlertSeverity, number> = { critical: 0, warning: 1, info: 2 }

function detailText(detail: Record<string, unknown>, key: string): string {
  const value = detail[key]
  return typeof value === 'string' ? value : ''
}

/**
 * Derives the alerts from the four reads the security centre already makes.
 *
 * A closed set, in a fixed order: the fleet hold, each quarantined machine, each
 * held machine, each active machine without an integrity baseline, each job the
 * gate refused, and the count of running work. No free-text matching, so an
 * action name the hub gains later cannot silently become an alert with the wrong
 * wording.
 */
export function deriveAlerts(
  status: AdminStatus,
  machines: AdminMachine[],
  jobs: AdminJob[],
  events: AdminAuditRow[],
): SecurityAlert[] {
  const alerts: SecurityAlert[] = []

  if (status.fleet_hold != null) {
    alerts.push({
      id: 'fleet-hold',
      severity: 'critical',
      title: 'The fleet is paused',
      detail: status.fleet_hold.reason,
      machine: null,
      when: status.fleet_hold.since,
    })
  }

  for (const machine of machines) {
    if (machine.status === 'quarantined') {
      alerts.push({
        id: `quarantined-${machine.id}`,
        severity: 'critical',
        title: 'Machine quarantined',
        detail: `${machine.hostname} takes no new work until it is released from the command line.`,
        machine: machine.id,
        when: null,
      })
    }
    if (machine.held != null) {
      alerts.push({
        id: `held-${machine.id}`,
        severity: 'warning',
        title: 'Machine stopped',
        detail: machine.held.reason,
        machine: machine.id,
        when: machine.held.since,
      })
    }
    if (machine.status === 'active' && machine.integrity === '') {
      alerts.push({
        id: `integrity-${machine.id}`,
        severity: 'warning',
        title: 'No integrity baseline',
        detail: `${machine.hostname} has reported no binary hash, so a change cannot be detected.`,
        machine: machine.id,
        when: null,
      })
    }
  }

  const refused = events.filter((event) => event.action === 'job.refused').slice(0, 5)
  for (const event of refused) {
    const reason = detailText(event.detail, 'reason')
    alerts.push({
      id: `refused-${event.id}`,
      severity: 'warning',
      title: 'A job was refused',
      detail: reason === '' ? 'The gate refused a job.' : reason,
      machine: event.machine,
      when: event.ts,
    })
  }

  const running = jobs.filter((job) => job.status === 'running').length
  if (running > 0) {
    alerts.push({
      id: 'running',
      severity: 'info',
      title: `${running} job${running === 1 ? '' : 's'} running`,
      detail: 'The process monitor below lists them.',
      machine: null,
      when: null,
    })
  }

  return alerts.sort((left, right) => {
    const bySeverity = ORDER[left.severity] - ORDER[right.severity]
    if (bySeverity !== 0) {
      return bySeverity
    }
    return left.id.localeCompare(right.id)
  })
}

/** Groups the jobs by the network policy they ran under. */
export function egressCounts(jobs: AdminJob[]): { policy: string; count: number }[] {
  const counts = new Map<string, number>()
  for (const job of jobs) {
    counts.set(job.network_policy, (counts.get(job.network_policy) ?? 0) + 1)
  }
  return [...counts.entries()]
    .map(([policy, count]) => ({ policy, count }))
    .sort((left, right) => left.policy.localeCompare(right.policy))
}

/** Returns the jobs that were allowed to reach the network. */
export function networkedJobs(jobs: AdminJob[]): AdminJob[] {
  return jobs.filter((job) => job.network_policy !== 'none')
}
