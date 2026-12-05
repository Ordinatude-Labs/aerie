/**
 * The lab inventory, as the window reads it.
 *
 * `GET /lab` is loopback only: the lab belongs to the installation, and the person at the
 * machine the hub runs on owns it. The read takes no API key, so this client has none.
 *
 * The read names a resource with `?resource=` when the evidence of one is wanted. A write
 * answers with the whole lab after the change, so the page redraws from one shape.
 */

/** The state of one resource's lock: a booking, not a fleet hold. */
export interface LabLock {
  /** `unlocked`, `held`, or `stale`. */
  state: string
  /** Who took it, or who left it, when there is somebody to name. */
  owner: string
  /** When it ends, in Unix seconds, or zero when it is unlocked. */
  until: number
}

/**
 * Whether a resource has a gateway adapter that can act on its machine.
 *
 * This build configures none: `configured` is false, `adapter` is `none`, and `detail` is
 * "no gateway adapter configured". A snapshot or restore through a gateway is refused.
 */
export interface LabGatewayStatus {
  configured: boolean
  adapter: string
  detail: string
}

/** One lab resource. The route names a vault entry, never a credential. */
export interface LabResource {
  id: string
  /** A build server, test VM, appliance, network unit, or shared directory. */
  kind: string
  name: string
  /** Comma-separated and normalised by the store. */
  labels: string
  owner: string
  /** How to reach it. Never a credential. */
  access_path: string
  /** A value a person wrote down. Nothing restores it. */
  snapshot_baseline: string
  /** A hash a person typed, or empty. */
  config_hash: string
  /** `ready`, `maintenance`, or `retired`. */
  status: string
  /** The enrolled machine this resource is, or empty. */
  machine: string
  /** The name of a vault entry, or empty. This page never shows it. */
  secret: string
  /** Whether the dispatcher can refuse a job for this resource's machine. */
  enforced: boolean
  /** Whether a gateway adapter can act on its machine. Optional for an older hub. */
  gateway?: LabGatewayStatus
  lock: LabLock
}

/** One piece of test evidence. The artefact is a path, not its content. */
export interface LabEvidence {
  id: string
  machine: string
  command: string
  operator: string
  artefact: string
  /** When it was recorded, in Unix seconds. */
  at: number
}

/** One recorded snapshot. It is a record, not a snapshot the hub can take. */
export interface LabSnapshot {
  id: string
  /** The label a person gave it. */
  label: string
  /** The hash that was recorded with it, or empty. */
  hash: string
  /** Who recorded it. */
  operator: string
  /** When it was recorded, in Unix seconds. */
  recorded_at: number
  /** True when this record is the resource's current baseline. */
  baseline: boolean
  /** When it became the baseline, or zero when it never was. */
  baseline_at: number
}

/** The lab as the route answers it. */
export interface LabState {
  on: boolean
  hidden: boolean
  kinds: string[]
  statuses: string[]
  resources: LabResource[]
  /** The selected resource's evidence, or empty when no resource was named. */
  evidence: LabEvidence[]
  /**
   * The selected resource's recorded snapshots, or empty when no resource was
   * named. A hub that predates snapshots omits the field entirely.
   */
  snapshots?: LabSnapshot[]
  /** The route's own sentence: an empty lab, or a hidden one. */
  message: string
}

/** One write the lab route takes from this page. */
export interface LabAction {
  action: 'lock' | 'unlock' | 'retire' | 'restore'
  name: string
  /** Who takes or releases the lock. */
  owner?: string
  /** The lock's lifetime, in seconds. Zero asks the store's default. */
  ttl_secs?: number
}

/** The lab client that the view uses. */
export interface LabClient {
  /** Reads the inventory, and the evidence of one resource when a name is given. */
  read(resource?: string): Promise<LabState>
  /** Takes or releases a lock, or moves a resource's status. */
  act(action: LabAction): Promise<LabState>
}

/** The options for the HTTP lab client. */
export interface HttpLabClientOptions {
  baseUrl: string
  fetchImpl?: typeof fetch
}

/** A refusal that carries the hub's sentence and the status it answered with. */
export class LabRefused extends Error {
  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message)
    this.name = 'LabRefused'
  }
}

/** Reads the hub's sentence from a refused response. */
async function refusalOf(response: Response, fallback: string): Promise<LabRefused> {
  const body = (await response.json().catch(() => null)) as {
    error?: { message?: string }
  } | null
  const message = body?.error?.message ?? ''
  return new LabRefused(message === '' ? fallback : message, response.status)
}

/** Builds a client that reads and writes the loopback lab route. */
export function createHttpLabClient(options: HttpLabClientOptions): LabClient {
  const doFetch = options.fetchImpl ?? fetch
  const base = options.baseUrl.replace(/\/$/, '')

  async function send(path: string, body?: LabAction): Promise<LabState> {
    const response = await doFetch(`${base}${path}`, {
      method: body == null ? 'GET' : 'POST',
      headers: body == null ? undefined : { 'Content-Type': 'application/json' },
      body: body == null ? undefined : JSON.stringify(body),
    })
    if (!response.ok) {
      throw await refusalOf(response, `The hub answered ${response.status} for ${path}.`)
    }
    return (await response.json()) as LabState
  }

  return {
    read(resource) {
      const query =
        resource == null || resource === ''
          ? ''
          : `?resource=${encodeURIComponent(resource)}`
      return send(`/lab${query}`)
    },
    act(action) {
      return send('/lab', action)
    },
  }
}
