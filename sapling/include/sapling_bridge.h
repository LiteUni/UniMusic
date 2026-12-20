#ifndef SAPLING_INCLUDE_SAPLING_BRIDGE_H_
#define SAPLING_INCLUDE_SAPLING_BRIDGE_H_

#include <stdbool.h>
#include <stddef.h>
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

typedef bool (*SPLControlledHTTPFetchFn)(const char *url, size_t maxBytes, uint8_t **outPtr,
                                         size_t *outLen);
typedef void (*SPLControlledHTTPFreeFn)(uint8_t *ptr, size_t len);

BOOL SPLValidateRemoteHTTPURL(NSURL *url, BOOL allowDebugLoopback);
NSURLRequest *SPLValidateHTTPRedirect(NSURL *currentURL, NSURLRequest *newRequest,
                                      NSUInteger priorHops);
void SPLSetControlledHTTPFetcher(SPLControlledHTTPFetchFn fetchFn, SPLControlledHTTPFreeFn freeFn);
id SPLFetchControlledHTTPData(NSURL *url, NSUInteger maxBytes, void (^completion)(NSData *data));
void SPLCancelControlledHTTPTask(id task);
#else
int64_t SPLRegisterView(void *nsView);
void *SPLResolveView(int64_t handle);
#endif

#endif  // SAPLING_INCLUDE_SAPLING_BRIDGE_H_
