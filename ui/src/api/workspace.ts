/**
 * The squad's shared workspace.
 *
 * The hub serves one read-only loopback route, `/shared-workspace`. A window has
 * no bot to name, and a version records the bot that wrote it, so the page only
 * reads: the files, one file's text, the diff against the version before it, and
 * the history.
 */

/** One squad that the route may answer for. */
export interface WorkspaceSquad {
  id: string
  name: string
}

/** One file in the workspace, as the route lists it. */
export interface WorkspaceFile {
  path: string
  /** The newest version's number. */
  version: number
  hash: string
  /** The file's size in characters. */
  chars: number
  /** The bot that wrote the newest version, or empty for the template. */
  author: string
  /** When it was written, in Unix seconds. */
  at: number
  /** The same time as the hub prints it, in UTC. */
  when: string
}

/** One version in a file's history, newest first. */
export interface WorkspaceVersion {
  version: number
  hash: string
  author: string
  at: number
  when: string
  /** The unified line diff from the version before it. */
  diff: string
}

/** The whole answer from `GET /shared-workspace`. */
export interface Workspace {
  /** Whether the usage profile lets the page draw the workspace. */
  on: boolean
  /** True when the profile hides the workspace. Nothing was deleted. */
  hidden: boolean
  squads: WorkspaceSquad[]
  squad: WorkspaceSquad | null
  files: WorkspaceFile[]
  /** The files a workspace starts with. */
  template: string[]
  /** The selected file's path, or empty when no version exists. */
  path: string
  /** The selected version's text. */
  content: string
  /** The selected version's number, or zero when the file has no version. */
  version: number
  hash: string
  /** The selected version's diff from the one before it. */
  diff: string
  versions: WorkspaceVersion[]
  /** A sentence the hub wants a person to read: hidden, empty, or no such version. */
  message: string
}

/** What a read selects. An empty query takes the first squad and its first file. */
export interface WorkspaceQuery {
  squad?: string
  path?: string
  version?: number
}

/** The client that the shared workspace page uses. */
export interface WorkspaceClient {
  read(query?: WorkspaceQuery): Promise<Workspace>
}

/** The options for the HTTP client. */
export interface HttpWorkspaceClientOptions {
  baseUrl: string
  fetchImpl?: typeof fetch
}

/** A refusal that names the status the hub answered with. */
export class WorkspaceRefused extends Error {
  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message)
    this.name = 'WorkspaceRefused'
  }
}

/** The shape of an error body that the hub returns. */
interface ErrorResponse {
  error?: { message?: string }
}

/** Builds the query string the loopback route reads. */
function queryString(query: WorkspaceQuery): string {
  const parts: string[] = []
  if (query.squad !== undefined && query.squad !== '') {
    parts.push(`squad=${encodeURIComponent(query.squad)}`)
  }
  if (query.path !== undefined && query.path !== '') {
    parts.push(`path=${encodeURIComponent(query.path)}`)
  }
  if (query.version !== undefined && query.version > 0) {
    parts.push(`version=${query.version}`)
  }
  return parts.length === 0 ? '' : `?${parts.join('&')}`
}

/** Creates a client that reads the shared workspace route. */
export function createHttpWorkspaceClient(
  options: HttpWorkspaceClientOptions,
): WorkspaceClient {
  const doFetch = options.fetchImpl ?? fetch
  const base = options.baseUrl.replace(/\/$/, '')
  return {
    async read(query = {}) {
      const target = `${base}/shared-workspace${queryString(query)}`
      const response = await doFetch(target, { method: 'GET' })
      if (!response.ok) {
        const body = (await response.json().catch(() => null)) as ErrorResponse | null
        throw new WorkspaceRefused(
          body?.error?.message ?? `The hub answered ${response.status} for the shared workspace.`,
          response.status,
        )
      }
      return (await response.json()) as Workspace
    },
  }
}
