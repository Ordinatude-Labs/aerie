/**
 * Shared values for the UI tests.
 *
 * A test states the field it is about and takes the rest from here, the same rule the fake clients
 * follow. `AdminStatus` has a dozen fields, and a literal in each file meant that adding one edited
 * every test that happened to need a status (issue #40).
 */

import type { AdminStatus } from '../api/admin'

/** A quiet fleet: nothing enrolled, nothing running, and no provider in use. */
export function adminStatus(overrides: Partial<AdminStatus> = {}): AdminStatus {
  return {
    version: '9.9.9',
    protocol: '2.0',
    machines: { total: 0, active: 0 },
    jobs: { open: 0 },
    audit: { rows: 0, head_hash: '' },
    fleet_hold: null,
    hub_lease: null,
    database: 'sqlite',
    provider: { running: null, stored: null, restart_needed: false },
    ...overrides,
  }
}
