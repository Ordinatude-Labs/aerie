<script setup lang="ts">
/**
 * The integrations page.
 *
 * It reads the loopback `GET /connectors` route: the connectors a bot may reach,
 * their host, scope, path prefixes, operations, and whether a credential is set,
 * plus the deny list. No credential value is in the answer, so none can appear
 * here.
 *
 * The route also accepts `add`, `assign`, and `deny`. Those are writes, so each
 * lives behind its own button and a form that is not on the page until it is
 * asked for. The hub's sentence is shown verbatim when it refuses one.
 */
import { computed, onMounted, reactive, ref } from 'vue'
import {
  VAlert,
  VBtn,
  VCard,
  VCardText,
  VCardTitle,
  VChip,
  VContainer,
  VProgressCircular,
  VSelect,
  VSwitch,
  VTable,
  VTextarea,
  VTextField,
} from 'vuetify/components'
import { createHttpConnectorClient } from '../api/connectors'
import type {
  Connector,
  ConnectorChange,
  ConnectorClient,
  ConnectorOperation,
  ConnectorPreset,
  Connectors,
} from '../api/connectors'
import { apiConfig } from '../api/config'

const props = defineProps<{ client?: ConnectorClient }>()

const config = apiConfig()
const client = ref<ConnectorClient>(
  props.client ?? createHttpConnectorClient({ baseUrl: config.baseUrl }),
)
const page = ref<Connectors>({
  connectors: [],
  denies: [],
  presets: [],
  scopes: [],
  ops: [],
})
const busy = ref<boolean>(false)
const error = ref<string>('')
const loaded = ref<boolean>(false)

const adding = ref<boolean>(false)
const assigning = ref<boolean>(false)
const denying = ref<boolean>(false)

const addForm = reactive({
  preset: '',
  name: '',
  transport: 'rest',
  scope_kind: 'project',
  scope_id: '',
  host: '',
  port: 443,
  statement: '',
  login: '',
  path_prefixes: '',
  template: '',
  schema: '',
  credential: '',
  write_credential: '',
  allow_private: false,
  allow_delete: false,
  rate_limit: 30,
  rate_window: 60,
})

const assignForm = reactive({
  connector: '',
  bot: '',
  write: false,
})

const denyForm = reactive({
  kind: 'host',
  value: '',
  note: '',
})

/** The scopes the route names, with the store's five as a fallback. */
const scopes = computed<string[]>(() =>
  page.value.scopes.length > 0
    ? page.value.scopes
    : ['environment', 'project', 'board', 'queue', 'system'],
)

/** The operations the route names. Every connector offers the same interface. */
const operations = computed<string[]>(() =>
  page.value.ops.length > 0
    ? page.value.ops
    : ['read', 'query', 'create', 'update', 'delete', 'webhook'],
)

/** The built-in presets the route offers, if this hub has any. */
const presets = computed<ConnectorPreset[]>(() => page.value.presets ?? [])

/** The connectors, by name, for the assignment form. */
const connectorNames = computed<string[]>(() =>
  page.value.connectors.map((connector) => connector.name),
)

const denyKinds = [
  { title: 'Host', value: 'host' },
  { title: 'Path', value: 'path' },
  { title: 'Organization', value: 'organization' },
  { title: 'Project', value: 'project' },
  { title: 'Repository', value: 'repository' },
  { title: 'Mailbox', value: 'mailbox' },
]

/** An addition needs a name, a scope, a host, and for REST a prefix and a template. */
const addSendable = computed<boolean>(
  () =>
    addForm.name.trim() !== '' &&
    addForm.scope_id.trim() !== '' &&
    addForm.host.trim() !== '' &&
    addForm.port > 0 &&
    (addForm.transport !== 'rest' ||
      (addForm.path_prefixes.trim() !== '' && addForm.template.trim() !== '')) &&
    (addForm.transport !== 'sql' || addForm.statement.trim() !== '') &&
    !busy.value,
)

const assignSendable = computed<boolean>(
  () => assignForm.connector !== '' && assignForm.bot.trim() !== '' && !busy.value,
)

const denySendable = computed<boolean>(
  () => denyForm.value.trim() !== '' && !busy.value,
)

/** Load the route once the page is mounted. */
async function load(): Promise<void> {
  busy.value = true
  error.value = ''
  try {
    page.value = await client.value.list()
    loaded.value = true
  } catch (error_) {
    error.value = error_ instanceof Error ? error_.message : 'the connectors read failed'
  } finally {
    busy.value = false
  }
}

/** Send one change, show the hub's answer, and keep the page on the new state. */
async function send(change: ConnectorChange): Promise<boolean> {
  busy.value = true
  error.value = ''
  try {
    page.value = await client.value.change(change)
    loaded.value = true
    return true
  } catch (error_) {
    error.value = error_ instanceof Error ? error_.message : 'the hub refused the change'
    return false
  } finally {
    busy.value = false
  }
}

/** Add one connector, then close the form. */
async function submitAdd(): Promise<void> {
  if (!addSendable.value) {
    return
  }
  const added = await send({
    action: 'add',
    preset: addForm.preset.trim(),
    name: addForm.name.trim(),
    transport: addForm.transport,
    scope_kind: addForm.scope_kind,
    scope_id: addForm.scope_id.trim(),
    host: addForm.host.trim(),
    port: addForm.port,
    statement: addForm.statement.trim(),
    login: addForm.login.trim(),
    path_prefixes: addForm.path_prefixes
      .split(/[\n,]/)
      .map((part) => part.trim())
      .filter((part) => part !== ''),
    template: addForm.template.trim(),
    schema: addForm.schema.trim(),
    credential: addForm.credential.trim(),
    write_credential: addForm.write_credential.trim(),
    allow_private: addForm.allow_private,
    allow_delete: addForm.allow_delete,
    rate_limit: addForm.rate_limit,
    rate_window: addForm.rate_window,
  })
  if (added) {
    adding.value = false
  }
}

/** Assign one bot to one connector, then close the form. */
async function submitAssign(): Promise<void> {
  if (!assignSendable.value) {
    return
  }
  const assigned = await send({
    action: 'assign',
    connector: assignForm.connector,
    bot: assignForm.bot.trim(),
    write: assignForm.write,
  })
  if (assigned) {
    assigning.value = false
  }
}

/** Add one deny-list entry, then close the form. */
async function submitDeny(): Promise<void> {
  if (!denySendable.value) {
    return
  }
  const denied = await send({
    action: 'deny',
    kind: denyForm.kind,
    value: denyForm.value.trim(),
    note: denyForm.note.trim(),
  })
  if (denied) {
    denying.value = false
  }
}

/** The scope as one phrase. */
function scopeText(connector: Connector): string {
  return `${connector.scope_kind}: ${connector.scope_id}`
}

/** The prefixes as one line. */
function prefixesText(connector: Connector): string {
  return connector.path_prefixes.length === 0
    ? '—'
    : connector.path_prefixes.join(', ')
}

/** The operations a connector carries, by name, or a dash when it carries none. */
function operationsText(operations: ConnectorOperation[]): string {
  return operations.length === 0
    ? '—'
    : operations.map((operation) => operation.name).join(', ')
}

/** The method and path template of one operation, as the table's second line. */
function operationDetail(operation: ConnectorOperation): string {
  return `${operation.method} ${operation.template}`
}

/** Fills the add form from a preset, and opens it so a person sees what it proposes. */
function usePreset(preset: ConnectorPreset): void {
  addForm.preset = preset.id
  addForm.name = preset.id
  addForm.scope_kind = preset.scope_kind
  addForm.host = preset.host
  addForm.port = preset.port
  addForm.path_prefixes = preset.path_prefixes.join('\n')
  addForm.template = preset.operations[0]?.template ?? ''
  adding.value = true
}

/** What the connector says about its credentials, never what they are. */
function credentialText(connector: Connector): string {
  if (!connector.read_credential && !connector.write_credential) {
    return 'none'
  }
  const parts: string[] = []
  if (connector.read_credential) {
    parts.push('read set')
  }
  if (connector.write_credential) {
    parts.push('write set')
  }
  return parts.join(' · ')
}

onMounted(load)
</script>

<template>
  <VContainer data-test="integrations-view">
    <VCard>
      <VCardTitle>Integrations</VCardTitle>
      <VCardText>
        <p class="text-body-2 mb-3">
          A connector is the hub's generic way to reach another system: one host,
          one scope, a path template, and a credential <em>reference</em>. The
          answer carries no credential value, so this page cannot show one.
        </p>

        <VAlert
          v-if="error !== ''"
          type="error"
          variant="tonal"
          class="mb-3"
          data-test="integrations-error"
        >
          {{ error }}
        </VAlert>

        <VProgressCircular
          v-if="busy"
          indeterminate
          class="mt-3"
          data-test="integrations-busy"
        />

        <VAlert
          v-if="loaded && page.hidden === true"
          type="info"
          variant="tonal"
          class="mb-3"
          data-test="integrations-hidden"
        >
          {{ page.message || 'The usage profile hides integrations; Settings -> How you work turns it back on. Nothing was deleted.' }}
        </VAlert>

        <template v-if="loaded && page.hidden !== true">
          <VAlert
            v-if="page.connectors.length === 0"
            type="info"
            variant="tonal"
            class="mb-3"
            data-test="integrations-empty"
          >
            No connector is configured. One is added with
            <code>aerie-hub connector add</code>, or here with the button below.
          </VAlert>

          <section
            v-if="presets.length > 0"
            class="mb-4"
            data-test="integrations-presets"
          >
            <h3 class="text-h6 mb-2">
              Presets
            </h3>
            <p class="text-body-2 mb-3">
              A preset fills a connector's host, path prefixes, and operations.
              Credentials are still named by you, and a preset grants nothing.
            </p>
            <VCard
              v-for="preset in presets"
              :key="preset.id"
              variant="outlined"
              class="mb-3"
              data-test="integrations-preset"
            >
              <VCardText>
                <div class="d-flex flex-wrap ga-2 align-center">
                  <strong>{{ preset.title }}</strong>
                  <span class="text-body-2 text-medium-emphasis">
                    {{ preset.id }} · {{ preset.host }}:{{ preset.port }} ·
                    {{ preset.scope_kind }}
                  </span>
                  <VBtn
                    size="small"
                    variant="tonal"
                    data-test="integrations-preset-use"
                    @click="usePreset(preset)"
                  >
                    Use
                  </VBtn>
                </div>
                <p
                  v-if="preset.summary !== ''"
                  class="text-body-2 mt-2"
                >
                  {{ preset.summary }}
                </p>
                <p
                  class="text-body-2 mt-2"
                  data-test="integrations-preset-operations"
                >
                  <strong>Operations:</strong>
                  {{ operationsText(preset.operations) }}
                </p>
              </VCardText>
            </VCard>
          </section>

          <VTable
            v-if="page.connectors.length > 0"
            density="compact"
            data-test="integrations-connectors"
          >
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Scope</th>
                <th scope="col">Host</th>
                <th scope="col">Path prefixes</th>
                <th scope="col">Operations</th>
                <th scope="col">Credentials</th>
                <th scope="col">Enabled</th>
              </tr>
            </thead>
            <tbody>
              <tr
                v-for="connector in page.connectors"
                :key="connector.name"
                data-test="integrations-connector"
              >
                <td>
                  {{ connector.name }}
                  <div class="text-caption">
                    {{ connector.kind }} · {{ connector.statement || connector.login || connector.template }}
                  </div>
                </td>
                <td>{{ scopeText(connector) }}</td>
                <td>{{ connector.host }}:{{ connector.port }}</td>
                <td>{{ prefixesText(connector) }}</td>
                <td data-test="integrations-operations">
                  <template v-if="connector.operations.length === 0">
                    —
                  </template>
                  <div
                    v-for="operation in connector.operations"
                    :key="operation.name"
                    data-test="integrations-operation"
                  >
                    <div>{{ operation.name }} · {{ operation.op }}</div>
                    <div class="text-caption">
                      {{ operationDetail(operation) }}
                    </div>
                  </div>
                </td>
                <td data-test="integrations-credential">
                  {{ credentialText(connector) }}
                </td>
                <td>
                  <VChip
                    :color="connector.enabled ? 'success' : 'default'"
                    size="small"
                  >
                    {{ connector.enabled ? 'enabled' : 'disabled' }}
                  </VChip>
                </td>
              </tr>
            </tbody>
          </VTable>

          <div class="text-caption mt-3">
            The route names operations
            <span data-test="integrations-ops">{{ operations.join(', ') }}</span>
            and scopes
            <span data-test="integrations-scopes">{{ scopes.join(', ') }}</span>.
          </div>

          <VAlert
            type="info"
            variant="tonal"
            class="mt-4"
            data-test="integrations-assignments"
          >
            This route does not list assignments. An assignment is the authority
            for which bot may read or write a connector; use the button below to
            set one, and the store is what decides.
          </VAlert>

          <div class="d-flex ga-2 mt-4 flex-wrap">
            <VBtn
              data-test="integrations-add-open"
              variant="tonal"
              @click="adding = !adding"
            >
              Add a connector
            </VBtn>
            <VBtn
              data-test="integrations-assign-open"
              variant="tonal"
              @click="assigning = !assigning"
            >
              Assign a connector
            </VBtn>
            <VBtn
              data-test="integrations-deny-open"
              variant="tonal"
              @click="denying = !denying"
            >
              Deny a target
            </VBtn>
          </div>

          <div
            v-if="adding"
            class="mt-4"
            data-test="integrations-add-form"
          >
            <h3 class="text-h6 mb-2">
              Add a connector
            </h3>
            <VAlert
              v-if="addForm.preset !== ''"
              type="info"
              variant="tonal"
              density="compact"
              class="mb-3"
              data-test="integrations-add-preset"
            >
              Using the {{ addForm.preset }} preset. Any field you fill replaces the
              preset's value; a field you leave empty keeps it.
            </VAlert>
            <div class="d-flex ga-2 flex-wrap">
              <VTextField
                v-model="addForm.name"
                data-test="integrations-add-name"
                density="compact"
                label="Name (lowercase letters, digits, - and _)"
                class="flex-grow-1"
              />
              <VSelect
                v-model="addForm.transport"
                data-test="integrations-add-transport"
                density="compact"
                :items="['rest', 'sql', 'smtp', 'imap', 'syslog']"
                label="Transport"
                class="flex-grow-0"
              />
            </div>
            <div class="d-flex ga-2 flex-wrap">
              <VSelect
                v-model="addForm.scope_kind"
                data-test="integrations-add-scope-kind"
                density="compact"
                :items="scopes"
                label="Scope kind"
                class="flex-grow-1"
              />
              <VTextField
                v-model="addForm.scope_id"
                data-test="integrations-add-scope-id"
                density="compact"
                label="Scope name"
                class="flex-grow-1"
              />
            </div>
            <div class="d-flex ga-2 flex-wrap">
              <VTextField
                v-model="addForm.host"
                data-test="integrations-add-host"
                density="compact"
                label="Host"
                class="flex-grow-1"
              />
              <VTextField
                v-model.number="addForm.port"
                data-test="integrations-add-port"
                density="compact"
                label="Port"
                type="number"
                class="flex-grow-0"
              />
            </div>
            <VTextField
              v-if="addForm.transport === 'sql'"
              v-model="addForm.statement"
              data-test="integrations-add-statement"
              density="compact"
              label="One read-only SQL statement"
            />
            <VTextField
              v-if="addForm.transport === 'smtp' || addForm.transport === 'imap'"
              v-model="addForm.login"
              data-test="integrations-add-login"
              density="compact"
              label="Login name"
            />
            <VTextarea
              v-if="addForm.transport === 'rest'"
              v-model="addForm.path_prefixes"
              data-test="integrations-add-prefixes"
              density="compact"
              label="Path prefixes, one per line"
              rows="2"
            />
            <VTextField
              v-if="addForm.transport === 'rest'"
              v-model="addForm.template"
              data-test="integrations-add-template"
              density="compact"
              label="Request template, such as /repos/{owner}/{repo}/issues"
            />
            <VTextarea
              v-model="addForm.schema"
              data-test="integrations-add-schema"
              density="compact"
              label="Response schema (optional)"
              rows="2"
            />
            <VTextField
              v-model="addForm.credential"
              data-test="integrations-add-credential"
              density="compact"
              label="Read credential reference"
            />
            <VTextField
              v-model="addForm.write_credential"
              data-test="integrations-add-write-credential"
              density="compact"
              label="Write credential reference"
            />
            <div class="d-flex ga-4 flex-wrap">
              <VSwitch
                v-model="addForm.allow_private"
                data-test="integrations-add-private"
                density="compact"
                label="Allow private addresses"
              />
              <VSwitch
                v-model="addForm.allow_delete"
                data-test="integrations-add-delete"
                density="compact"
                label="Allow delete"
              />
            </div>
            <div class="d-flex ga-2 flex-wrap">
              <VTextField
                v-model.number="addForm.rate_limit"
                data-test="integrations-add-rate"
                density="compact"
                label="Writes per window"
                type="number"
              />
              <VTextField
                v-model.number="addForm.rate_window"
                data-test="integrations-add-window"
                density="compact"
                label="Window, in seconds"
                type="number"
              />
            </div>
            <VBtn
              class="mt-2"
              :disabled="!addSendable"
              data-test="integrations-add-submit"
              @click="submitAdd"
            >
              Add connector
            </VBtn>
          </div>

          <div
            v-if="assigning"
            class="mt-4"
            data-test="integrations-assign-form"
          >
            <h3 class="text-h6 mb-2">
              Assign a connector
            </h3>
            <VSelect
              v-model="assignForm.connector"
              data-test="integrations-assign-connector"
              density="compact"
              :items="connectorNames"
              label="Connector"
            />
            <VTextField
              v-model="assignForm.bot"
              data-test="integrations-assign-bot"
              density="compact"
              label="Bot"
            />
            <VSwitch
              v-model="assignForm.write"
              data-test="integrations-assign-write"
              density="compact"
              label="May write"
            />
            <VBtn
              class="mt-2"
              :disabled="!assignSendable"
              data-test="integrations-assign-submit"
              @click="submitAssign"
            >
              Assign
            </VBtn>
          </div>

          <div
            v-if="denying"
            class="mt-4"
            data-test="integrations-deny-form"
          >
            <h3 class="text-h6 mb-2">
              Deny a target
            </h3>
            <VSelect
              v-model="denyForm.kind"
              data-test="integrations-deny-kind"
              density="compact"
              :items="denyKinds"
              label="Kind"
            />
            <VTextField
              v-model="denyForm.value"
              data-test="integrations-deny-value"
              density="compact"
              label="Value"
            />
            <VTextField
              v-model="denyForm.note"
              data-test="integrations-deny-note"
              density="compact"
              label="Why it is denied"
            />
            <VBtn
              class="mt-2"
              :disabled="!denySendable"
              data-test="integrations-deny-submit"
              @click="submitDeny"
            >
              Deny
            </VBtn>
          </div>

          <section class="mt-6">
            <h2 class="text-h6">
              Deny list
            </h2>
            <p
              v-if="page.denies.length === 0"
              class="text-body-2 text-medium-emphasis"
              data-test="integrations-no-denies"
            >
              The deny list is empty. A denied target is refused before a request
              is made.
            </p>
            <VTable
              v-if="page.denies.length > 0"
              density="compact"
              data-test="integrations-denies"
            >
              <thead>
                <tr>
                  <th scope="col">Kind</th>
                  <th scope="col">Value</th>
                  <th scope="col">Note</th>
                </tr>
              </thead>
              <tbody>
                <tr
                  v-for="denied in page.denies"
                  :key="`${denied.denied}:${denied.value}`"
                  data-test="integrations-deny"
                >
                  <td>{{ denied.denied }}</td>
                  <td>{{ denied.value }}</td>
                  <td>{{ denied.note }}</td>
                </tr>
              </tbody>
            </VTable>
          </section>
        </template>
      </VCardText>
    </VCard>
  </VContainer>
</template>
