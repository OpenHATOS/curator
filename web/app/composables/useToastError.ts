import { ApiError } from './useApi'

/** Returns a function that shows an error in a toast, using the server's detail text. */
export function useToastError() {
  const toast = useToast()

  return (err: unknown) => {
    const description = err instanceof ApiError ? err.detail : 'Something went wrong.'
    toast.add({ title: 'Error', description, color: 'error' })
  }
}
