import { describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import { VBtn } from 'vuetify/components'
import ChatView from '../ChatView.vue'
import { vuetify } from '../../plugins/vuetify'
import { createMockChatClient } from '../../api/chat'
import type { ChatClient, ChatSendResult } from '../../api/chat'

interface DeferredSend {
  promise: Promise<ChatSendResult>
  resolve: (value: ChatSendResult) => void
}

function deferredSend(): DeferredSend {
  const pending: { resolve?: (value: ChatSendResult) => void } = {}
  const promise = new Promise<ChatSendResult>((resolve) => {
    pending.resolve = resolve
  })
  return {
    promise,
    resolve: (value) => {
      pending.resolve?.(value)
    },
  }
}

function fakeClient(send: ChatClient['send']): ChatClient {
  return {
    send,
    history: () => Promise.resolve([]),
  }
}

function mountView(client: ChatClient): ReturnType<typeof mount> {
  return mount(ChatView, {
    props: { client },
    global: { plugins: [vuetify] },
  })
}

async function sendPrompt(
  wrapper: ReturnType<typeof mount>,
  text: string,
): Promise<void> {
  await wrapper.get('[data-testid="prompt"] textarea').setValue(text)
  await wrapper.get('[data-testid="send"]').trigger('click')
  await flushPromises()
}

describe('ChatView', () => {
  it('appends the question and shows the reply', async () => {
    const send = vi.fn<ChatClient['send']>()
    send.mockResolvedValue({ conversation: 'c1', reply: 'Hello back' })
    const wrapper = mountView(fakeClient(send))

    await sendPrompt(wrapper, 'Hello')

    expect(wrapper.text()).toContain('Hello')
    expect(wrapper.text()).toContain('Hello back')
  })

  it('disables the send button while a reply is in flight', async () => {
    const pending = deferredSend()
    const send = vi.fn<ChatClient['send']>()
    send.mockReturnValue(pending.promise)
    const wrapper = mountView(fakeClient(send))

    await wrapper.get('[data-testid="prompt"] textarea').setValue('Wait')
    await wrapper.get('[data-testid="send"]').trigger('click')
    await flushPromises()

    expect(wrapper.getComponent(VBtn).props('disabled')).toBe(true)

    pending.resolve({ conversation: 'c1', reply: 'Done' })
    await flushPromises()

    expect(wrapper.getComponent(VBtn).props('disabled')).toBe(false)
  })

  it('shows the failure text when the client rejects', async () => {
    const send = vi.fn<ChatClient['send']>()
    send.mockRejectedValue(new Error('hub offline'))
    const wrapper = mountView(fakeClient(send))

    await sendPrompt(wrapper, 'Hello')

    expect(wrapper.get('[data-testid="error"]').text()).toContain('hub offline')
  })

  it('reuses the conversation id from the first reply', async () => {
    const send = vi.fn<ChatClient['send']>()
    send.mockResolvedValueOnce({ conversation: 'c1', reply: 'First' })
    send.mockResolvedValueOnce({ conversation: 'c1', reply: 'Second' })
    const wrapper = mountView(fakeClient(send))

    await sendPrompt(wrapper, 'One')
    await sendPrompt(wrapper, 'Two')

    expect(send).toHaveBeenNthCalledWith(1, 'One', undefined)
    expect(send).toHaveBeenNthCalledWith(2, 'Two', 'c1')
  })

  it('sends on Ctrl+Enter', async () => {
    const send = vi.fn<ChatClient['send']>()
    send.mockResolvedValue({ conversation: 'c1', reply: 'Sent' })
    const wrapper = mountView(fakeClient(send))
    const prompt = wrapper.get('[data-testid="prompt"] textarea')

    await prompt.setValue('Shortcut')
    await prompt.trigger('keydown', { key: 'Enter', ctrlKey: true })
    await flushPromises()

    expect(send).toHaveBeenCalledTimes(1)
    expect(send).toHaveBeenCalledWith('Shortcut', undefined)
  })

  it('keeps the mock conversation in memory', async () => {
    const client = createMockChatClient()

    const first = await client.send('Hi')
    const second = await client.send('Again', first.conversation)
    const messages = await client.history(first.conversation)

    expect(second.conversation).toBe(first.conversation)
    expect(second.reply).toContain('Again')
    expect(messages).toHaveLength(4)
  })
})
