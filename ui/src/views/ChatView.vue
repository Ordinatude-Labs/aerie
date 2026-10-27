<script setup lang="ts">
import { computed, ref } from 'vue'
import {
  VAlert,
  VBtn,
  VCard,
  VCardText,
  VContainer,
  VList,
  VListItem,
  VListItemSubtitle,
  VListItemTitle,
  VTextField,
  VTextarea,
} from 'vuetify/components'
import { createHttpChatClient, createMockChatClient } from '../api/chat'
import type { ChatClient, ChatMessage } from '../api/chat'
import { apiConfig, setApiToken } from '../api/config'

const props = defineProps<{ client?: ChatClient }>()

const config = apiConfig()
const fallbackClient = ref<ChatClient>(
  config.baseUrl === ''
    ? createMockChatClient()
    : createHttpChatClient(config),
)
// The hub refuses a chat request without an API key, and the key is not built
// into the page, so the operator supplies it once per page load.
const tokenInput = ref<string>('')
const signedIn = ref<boolean>(config.token !== '')
const client = computed<ChatClient>(() => props.client ?? fallbackClient.value)
const clientLabel = computed<string>(() => {
  if (props.client != null) {
    return 'a client from the parent'
  }
  return config.baseUrl === '' ? 'the mock client' : 'the HTTP client'
})
const needsToken = computed<boolean>(
  () => props.client == null && config.baseUrl !== '' && !signedIn.value,
)

function signIn(): void {
  setApiToken(tokenInput.value)
  fallbackClient.value = createHttpChatClient(apiConfig())
  signedIn.value = apiConfig().token !== ''
  tokenInput.value = ''
}

const messages = ref<ChatMessage[]>([])
const prompt = ref<string>('')
const conversation = ref<string | null>(null)
const busy = ref<boolean>(false)
const error = ref<string>('')

function messageOf(cause: unknown): string {
  if (cause instanceof Error) {
    return cause.message
  }
  return 'The chat request failed.'
}

async function handleSend(): Promise<void> {
  if (busy.value || needsToken.value || prompt.value.trim() === '') {
    return
  }
  const text = prompt.value.trim()
  busy.value = true
  error.value = ''
  messages.value.push({ role: 'user', content: text })
  prompt.value = ''
  try {
    const result = await client.value.send(text, conversation.value ?? undefined)
    conversation.value = result.conversation
    messages.value.push({ role: 'assistant', content: result.reply })
  }
  catch (cause: unknown) {
    error.value = messageOf(cause)
  }
  finally {
    busy.value = false
  }
}
</script>

<template>
  <VContainer>
    <h1 class="text-h4 mb-4">
      Chat
    </h1>
    <VCard variant="tonal">
      <VCardText>
        <VList data-testid="messages">
          <VListItem
            v-for="(message, index) in messages"
            :key="index"
          >
            <VListItemTitle>{{ message.role === 'user' ? 'You' : 'Aerie' }}</VListItemTitle>
            <VListItemSubtitle class="text-wrap">
              {{ message.content }}
            </VListItemSubtitle>
          </VListItem>
        </VList>
        <p
          v-if="messages.length === 0"
          class="text-body-2 mb-4"
        >
          Send a prompt to start the conversation.
        </p>
        <VAlert
          v-if="error !== ''"
          class="mb-4"
          data-testid="error"
          density="compact"
          type="error"
          variant="tonal"
        >
          {{ error }}
        </VAlert>
        <div
          v-if="needsToken"
          class="d-flex align-center ga-4 mb-4"
          data-testid="token-row"
        >
          <VTextField
            v-model="tokenInput"
            data-testid="token"
            density="compact"
            label="Hub API key"
            type="password"
            @keydown.enter.prevent="signIn"
          />
          <VBtn
            data-testid="sign-in"
            @click="signIn"
          >
            Use key
          </VBtn>
        </div>
        <VTextarea
          v-model="prompt"
          data-testid="prompt"
          density="compact"
          label="Prompt"
          rows="3"
          @keydown.ctrl.enter.prevent="handleSend"
        />
        <div class="d-flex align-center ga-4 mt-4">
          <VBtn
            data-testid="send"
            :disabled="busy"
            @click="handleSend"
          >
            Send
          </VBtn>
          <span class="text-caption">Press Ctrl+Enter to send.</span>
        </div>
        <p
          class="text-caption mt-2"
          data-testid="client-name"
        >
          Client in use: {{ clientLabel }}.
        </p>
      </VCardText>
    </VCard>
  </VContainer>
</template>
