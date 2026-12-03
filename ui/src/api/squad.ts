/**
 * The squad and board surface.
 *
 * Both routes are loopback, for the reason `/board` is (ADR 0037): a squad is
 * read and a membership is changed on `/squad`, and a squad's tasks are read on
 * `/board`. They are on the hub's own origin, so the page sends no credential —
 * the hub trusts the machine it runs on, and nothing here can carry a key.
 *
 * The types mirror the JSON the hub's own routes answer with. A member is a name,
 * a role, and whether it supervises; a task is the board's row with its owner
 * resolved to a name. No value is a secret, and there is no field where one
 * would go.
 */

/** One squad a person can pick. */
export interface SquadSummary {
  id: string
  name: string
}

/** One bot in a squad. It carries one role, and at most one member supervises. */
export interface SquadMember {
  id: string
  name: string
  /** A §7.15 role, or empty for a bot made without one. */
  role: string
  supervisor: boolean
}

/** The `/squad` read: the squads, the selected one, and its members. */
export interface SquadPage {
  /** False when the usage profile hides squads. The rows stay; the surface is hidden. */
  on: boolean
  hidden: boolean
  squads: SquadSummary[]
  squad: SquadSummary | null
  members: SquadMember[]
  /** The roles a member can carry. */
  roles: string[]
  /** The hub's own sentence, or empty when there is nothing to say. */
  message: string
}

/** One task on a squad's board. */
export interface BoardTask {
  id: string
  title: string
  description: string
  /** One of the board's states: open, assigned, active, blocked, done, cancelled. */
  state: string
  priority: string
  /** The owner's name, or empty while the task is unowned. */
  owner: string
  evidence: string
  blocker: string
  /** The bot that owns the unblock, or empty. */
  unblock_owner: string
  needs_verification: boolean
  /** The reviewer's name, or empty. */
  verified_by: string
  task_type: string
  required_role: string
  type_title: string
  required_evidence: string[]
}

/** The `/board` read: the selected squad's tasks, grouped by the state each one holds. */
export interface BoardPage {
  on: boolean
  hidden: boolean
  squad: string | null
  /** The board's name, or null when the squad has no board yet. */
  board: string | null
  /** The board's own states, in the order the hub serves them. */
  states: string[]
  tasks: BoardTask[]
  message: string
}

/** One membership action, as `/squad` takes it. */
export interface SquadAction {
  action: 'create' | 'join' | 'role' | 'supervisor' | 'remove'
  /** The bot the action names, for join, role, supervisor, and remove. */
  bot?: string
  /** The role for a role action. */
  role?: string
  /** The squad's name for a create. */
  name?: string
}

/** The client the squad page uses. */
export interface SquadClient {
  /** Reads the squads and the selected squad's members. */
  read(squad?: string): Promise<SquadPage>
  /** Reads the selected squad's task board. */
  board(squad?: string): Promise<BoardPage>
  /** Reports one membership action, and answers the squad after it. */
  act(squad: string | undefined, action: SquadAction): Promise<SquadPage>
}

/** The options for the HTTP squad client. */
export interface HttpSquadClientOptions {
  baseUrl: string
  fetchImpl?: typeof fetch
}

/** A refusal that names the status the hub answered with. */
export class SquadRefused extends Error {
  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message)
    this.name = 'SquadRefused'
  }
}

/** The hub's error envelope, as the loopback routes write it. */
interface ErrorBody {
  error?: { message?: string }
}

/** Reads one JSON answer and turns a refusal into the hub's own sentence. */
async function send<T>(
  fetchImpl: typeof fetch,
  url: string,
  init: RequestInit,
): Promise<T> {
  const response = await fetchImpl(url, init)
  const body: unknown = await response.json().catch(() => null)
  if (!response.ok) {
    const message = (body as ErrorBody | null)?.error?.message
    throw new SquadRefused(
      message ?? `The hub answered ${response.status} for ${url}.`,
      response.status,
    )
  }
  return body as T
}

/** The query that names a squad, or the empty string. */
function query(squad: string | undefined): string {
  return squad == null || squad === '' ? '' : `?squad=${encodeURIComponent(squad)}`
}

/** Builds a client that reads and writes the loopback squad routes. */
export function createHttpSquadClient(options: HttpSquadClientOptions): SquadClient {
  const doFetch = options.fetchImpl ?? fetch
  const base = options.baseUrl.replace(/\/$/, '')
  return {
    async read(squad) {
      return send<SquadPage>(doFetch, `${base}/squad${query(squad)}`, { method: 'GET' })
    },
    async board(squad) {
      return send<BoardPage>(doFetch, `${base}/board${query(squad)}`, { method: 'GET' })
    },
    async act(squad, action) {
      return send<SquadPage>(doFetch, `${base}/squad${query(squad)}`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(action),
      })
    },
  }
}
