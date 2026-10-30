import type { DesktopSession, DesktopSessionOptions } from './session'

/** Opens a desktop session. A test supplies its own to stand in for the socket. */
export type DesktopSessionFactory = (
  options: DesktopSessionOptions,
) => DesktopSession
