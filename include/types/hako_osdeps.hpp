#ifndef _HAKO_OSDEPS_HPP_
#define _HAKO_OSDEPS_HPP_

/*
 * OS-dependent process identity.
 *
 * The shared-memory pid fields are plain uint32_t (Rust `u32`), so this
 * header only needs the platform pid type plus the inline `hako_current_pid`
 * helpers (they replace the former core/context/hako_context.hpp wrapper
 * class). Everything else the pro layer uses from the OS comes in through
 * the concrete system headers it includes directly (<unistd.h>,
 * <windows.h>, ...); this file must stay lean because every core header
 * reaches it through types/hako_types.hpp.
 */
#ifndef WIN32

#include <sys/types.h>
#include <unistd.h>

typedef pid_t pid_type;

inline pid_type hako_current_pid()
{
    return getpid();
}

#else

#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
typedef DWORD pid_type;

inline pid_type hako_current_pid()
{
    return GetCurrentProcessId();
}

#endif /* WIN32 */

#endif /* _HAKO_OSDEPS_HPP_ */
