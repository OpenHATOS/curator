export default defineAppConfig({
  ui: {
    colors: {
      primary: 'spotlight',
      neutral: 'gallery',
      success: 'patina',
      warning: 'spotlight',
      error: 'refusal',
      info: 'gallery',
    },
    card: {
      slots: {
        root: 'rounded-md bg-[#121b27] ring-1 ring-[#253244] divide-y divide-[#253244]',
      },
    },
    modal: {
      slots: {
        content: 'bg-[#121b27] ring-1 ring-[#2c3b4f] divide-y divide-[#253244]',
      },
    },
    button: {
      slots: {
        base: 'transition-colors duration-150',
      },
    },
  },
})
