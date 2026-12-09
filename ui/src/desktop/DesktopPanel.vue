<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from 'vue'
import {
  VAlert,
  VBtn,
  VCard,
  VCardActions,
  VCardText,
  VCardTitle,
  VSwitch,
  VTextField,
} from 'vuetify/components'
import { openDesktopSession } from './session'
import type { DesktopSession } from './session'
import type { DesktopSessionFactory } from './factory'

const props = defineProps<{
  /** The machine that runs the session. */
  machine: string
  /** A session id that fills the field, as the route wrapper does. */
  session?: string
  /** A factory for the connection. The panel uses the real socket when omitted. */
  sessionFactory?: DesktopSessionFactory
}>()

/** The state that the status line shows. */
type Phase = 'no-ticket' | 'connecting' | 'connected' | 'closed' | 'error'

const factory = computed<DesktopSessionFactory>(
  () => props.sessionFactory ?? openDesktopSession,
)

const ticket = ref<string>('')
const sessionId = ref<string>(props.session ?? '')
const viewOnly = ref<boolean>(true)
const phase = ref<Phase>('no-ticket')
const error = ref<string>('')
const reason = ref<string>('')
const canvas = ref<HTMLCanvasElement | null>(null)
const connection = ref<DesktopSession | null>(null)
const pasting = ref<boolean>(false)

/** Build the hub URL from the page, so the scheme follows the page scheme. */
function socketUrl(id: string): string {
  const scheme = globalThis.location.protocol === 'https:' ? 'wss:' : 'ws:'
  return `${scheme}//${globalThis.location.host}/admin/desktop/${encodeURIComponent(id)}`
}

/** Draw one whole frame. The session reuses the buffer, so this copies it. */
function draw(rgba: Uint8ClampedArray, width: number, height: number): void {
  // A frame arriving is the fact that the session works. A canvas this browser
  // will not give a 2D context to is a display problem, not a connection one, so
  // the phase moves before anything is drawn.
  phase.value = 'connected'
  const element = canvas.value
  if (element == null) {
    return
  }
  if (element.width !== width || element.height !== height) {
    element.width = width
    element.height = height
  }
  const context = element.getContext('2d')
  if (context == null) {
    return
  }
  context.putImageData(new ImageData(new Uint8ClampedArray(rgba), width, height), 0, 0)
}

/** Open the session. The ticket goes to the factory and nowhere else. */
function connect(): void {
  const value = ticket.value.trim()
  if (value === '') {
    phase.value = 'no-ticket'
    return
  }
  const id = sessionId.value.trim()
  if (id === '') {
    error.value = 'Enter the session id first.'
    phase.value = 'error'
    return
  }
  connection.value?.close()
  error.value = ''
  reason.value = ''
  phase.value = 'connecting'
  connection.value = factory.value({
    url: socketUrl(id),
    ticket: value,
    viewOnly: viewOnly.value,
    onFrame: draw,
    onError: (message: string) => {
      error.value = message
      phase.value = 'error'
      connection.value = null
    },
    onClose: (why: string) => {
      reason.value = why
      phase.value = 'closed'
      connection.value = null
    },
  })
  // The socket holds the ticket now. It is single use, so the field goes empty.
  ticket.value = ''
}

/**
 * Reads the local clipboard and pastes it into the desktop.
 *
 * The read is a gesture and not a poll: the browser asks the operator, and this
 * runs only from the button. The text goes as one control frame, and the agent
 * turns it into an RFB cut-text message, which a view-only session refuses.
 */
async function paste(): Promise<void> {
  const open = connection.value
  if (open == null) {
    return
  }
  if (typeof navigator === 'undefined' || navigator.clipboard == null) {
    error.value = 'This browser does not give the page the clipboard.'
    phase.value = 'error'
    return
  }
  pasting.value = true
  try {
    const text = await navigator.clipboard.readText()
    if (text !== '') {
      open.sendPaste(text)
    }
  } catch {
    error.value = 'The browser refused the clipboard read.'
    phase.value = 'error'
  } finally {
    pasting.value = false
  }
}

/** Close the session from this page. */
function disconnect(): void {
  connection.value?.close()
  connection.value = null
  phase.value = 'closed'
  reason.value = ''
}

/** The keysyms for the keys that do not map to one character. */
const NAMED_KEYS: Readonly<Record<string, number>> = {
  Backspace: 0xff08,
  Tab: 0xff09,
  Enter: 0xff0d,
  Escape: 0xff1b,
  Home: 0xff50,
  ArrowLeft: 0xff51,
  ArrowUp: 0xff52,
  ArrowRight: 0xff53,
  ArrowDown: 0xff54,
  Delete: 0xffff,
}

/** Map a browser key to an RFB keysym. */
function keysym(event: KeyboardEvent): number {
  if (event.key.length === 1) {
    return event.key.codePointAt(0) ?? 0
  }
  return NAMED_KEYS[event.key] ?? 0xfffd
}

/** Send a pointer event in the frame coordinates of the canvas. */
function pointer(event: MouseEvent, mask: number): void {
  const element = canvas.value
  const active = connection.value
  if (element == null || active == null) {
    return
  }
  const rect = element.getBoundingClientRect()
  if (rect.width === 0 || rect.height === 0) {
    return
  }
  const x = Math.round(((event.clientX - rect.left) / rect.width) * element.width)
  const y = Math.round(((event.clientY - rect.top) / rect.height) * element.height)
  active.sendPointer(mask, x, y)
}

onBeforeUnmount(() => {
  connection.value?.close()
  connection.value = null
})
</script>

<template>
  <VCard data-test="desktop-panel">
    <VCardTitle>Desktop for {{ machine }}</VCardTitle>
    <VCardText>
      <p class="text-body-2 mb-3">
        A ticket is issued on the command line with
        <code>aerie-hub desktop ticket &lt;session&gt;</code>; this page cannot
        mint one.
      </p>
      <VTextField
        v-model="ticket"
        data-test="desktop-ticket"
        label="Ticket"
        type="password"
        density="compact"
        autocomplete="off"
      />
      <VTextField
        v-model="sessionId"
        data-test="desktop-session"
        label="Session id"
        density="compact"
        hint="The session id comes from aerie-hub desktop open <machine> <display>."
        persistent-hint
        class="mb-4"
      />
      <VSwitch
        v-model="viewOnly"
        data-test="desktop-view-only"
        label="View only"
        density="compact"
        hide-details
      />
      <p class="text-body-2">
        View only is on by default. A session that was not opened with input
        cannot accept input.
      </p>

      <div
        v-if="phase === 'no-ticket'"
        class="mt-3"
        data-test="desktop-no-ticket"
      >
        No ticket. Enter a ticket and a session id first.
      </div>
      <div
        v-else-if="phase === 'connecting'"
        class="mt-3"
        data-test="desktop-connecting"
      >
        Connecting to session {{ sessionId }}.
      </div>
      <div
        v-else-if="phase === 'connected'"
        class="mt-3"
        data-test="desktop-connected"
      >
        Connected. The view is read only when View only is on.
      </div>
      <div
        v-else-if="phase === 'closed'"
        class="mt-3"
        data-test="desktop-closed"
      >
        The desktop session is closed. {{ reason }}
      </div>
      <VAlert
        v-else-if="phase === 'error'"
        type="error"
        variant="tonal"
        class="mt-3"
        data-test="desktop-error"
      >
        {{ error }}
      </VAlert>

      <canvas
        ref="canvas"
        data-test="desktop-canvas"
        class="desktop-canvas mt-3"
        tabindex="0"
        @mousedown="pointer($event, 1)"
        @mouseup="pointer($event, 0)"
        @mousemove="pointer($event, 0)"
        @keydown.prevent="connection?.sendKey(true, keysym($event))"
        @keyup.prevent="connection?.sendKey(false, keysym($event))"
      />
    </VCardText>
    <VCardActions>
      <VBtn
        data-test="desktop-connect"
        @click="connect"
      >
        Connect
      </VBtn>
      <VBtn
        v-if="phase === 'connected' && !viewOnly"
        data-test="desktop-paste"
        :disabled="pasting"
        @click="paste"
      >
        Paste
      </VBtn>
      <VBtn
        v-if="phase === 'connecting' || phase === 'connected'"
        data-test="desktop-disconnect"
        @click="disconnect"
      >
        Disconnect
      </VBtn>
    </VCardActions>
  </VCard>
</template>

<style scoped>
.desktop-canvas {
  width: 100%;
  background: #111;
}

.desktop-canvas:focus {
  outline: 2px solid rgb(var(--v-theme-primary));
}
</style>
