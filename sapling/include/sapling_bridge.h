#ifndef SAPLING_INCLUDE_SAPLING_BRIDGE_H_
#define SAPLING_INCLUDE_SAPLING_BRIDGE_H_

#include <stdint.h>

#ifdef __OBJC__
#import <AppKit/AppKit.h>
#endif

typedef void (*SPLPostEventFn)(uint64_t handler, const char *payload);

void SPLPostEvent(uint64_t handler, const char *payload);
void *SPLPostEventPtr(void);
#ifdef __OBJC__
int64_t SPLRegisterView(NSView *view);
NSView *SPLResolveView(int64_t handle);
#else
int64_t SPLRegisterView(void *nsView);
void *SPLResolveView(int64_t handle);
#endif

#endif  // SAPLING_INCLUDE_SAPLING_BRIDGE_H_
