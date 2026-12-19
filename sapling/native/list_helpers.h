#ifndef SAPLING_NATIVE_LIST_HELPERS_H_
#define SAPLING_NATIVE_LIST_HELPERS_H_

#include <stdint.h>

#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

@interface SaplingFlippedView : NSView
@end

@class SaplingScrollClipObserver;

@interface SaplingInteractiveControlView : NSView
@property(nonatomic, assign) BOOL hovered;
@property(nonatomic, assign) BOOL pressed;
@property(nonatomic, assign) uint64_t handler;
@property(nonatomic, strong) NSTrackingArea *tracking;
@property(nonatomic, strong) SaplingScrollClipObserver *scrollObserver;
- (void)stateDidChangeAnimated:(BOOL)animated isPress:(BOOL)isPress;
- (void)resetInteractionState;
@end

@interface SaplingScrollClipObserver : NSObject
@property(nonatomic, weak) NSView *hostView;
@property(nonatomic, weak) NSClipView *observedClipView;
@property(nonatomic, copy) void (^onBoundsChanged)(void);
- (instancetype)initWithHostView:(NSView *)hostView onBoundsChanged:(void (^)(void))onBoundsChanged;
- (void)attach;
- (void)detach;
@end

@interface SaplingFluidHoverController : NSObject
@property(nonatomic, weak) NSView *hostView;
@property(nonatomic, assign) BOOL enabled;
@property(nonatomic, assign) CGFloat cornerRadius;
@property(nonatomic, strong) CALayer *layer;
@property(nonatomic, assign) BOOL pointerInside;
@property(nonatomic, assign) NSInteger litIndex;
@property(nonatomic, weak) NSView *litView;
- (instancetype)initWithHostView:(NSView *)hostView;
- (void)enableWithCornerRadius:(CGFloat)cornerRadius;
- (void)refreshColors;
- (void)snapToRect:(CGRect)rect;
- (void)hideAnimated:(BOOL)animated;
- (void)updateToRect:(CGRect)rect snap:(BOOL)snap itemChanged:(BOOL)itemChanged;
@end

@interface SaplingReorderController : NSObject
@property(nonatomic, weak) NSView *hostView;
@property(nonatomic, assign) uint64_t reorderHandler;
@property(nonatomic, assign) NSInteger dragFromIndex;
@property(nonatomic, assign) NSInteger dragToIndex;
@property(nonatomic, assign) CGFloat dragStartY;
@property(nonatomic, assign) CGFloat dragGrabOffsetY;
@property(nonatomic, assign) CGFloat dragRowHeight;
@property(nonatomic, assign) BOOL dragging;
@property(nonatomic, assign) BOOL hasAppliedRowVisuals;
@property(nonatomic, strong) CALayer *floatingLayer;
@property(nonatomic, strong) NSMutableArray<NSNumber *> *slotOffsets;
@property(nonatomic, assign) uint64_t dragToken;

- (instancetype)initWithHostView:(NSView *)hostView;
- (void)resetImmediateWithRows:(id<NSFastEnumeration>)rows;
- (void)beginAtPoint:(NSPoint)pt rowIndex:(NSInteger)rowIndex;
- (void)updateDragAtPoint:(NSPoint)pt
                     rows:(NSArray<NSView *> *)rows
                     minY:(CGFloat)minY
                     maxY:(CGFloat)maxY
                  strideY:(CGFloat)strideY
                  flipped:(BOOL)flipped
                hoverHide:(CALayer *)fluidHoverLayer;
- (void)endDragWithRows:(NSArray<NSView *> *)rows
          resetIterable:(id<NSFastEnumeration>)resetIterable
                  event:(NSEvent *)event
       dispatchFallback:(BOOL)dispatchFallback;
@end

void SPLSetFluidHoverFlag(NSView *host, BOOL enabled);
BOOL SPLHasFluidHoverFlag(NSView *host);
void SPLSetPillStripFlag(NSView *host, BOOL enabled);
BOOL SPLHasPillStripFlag(NSView *host);
void SPLGlassPillSetStripHovered(NSView *view, BOOL hovered, BOOL animated);

#endif  // SAPLING_NATIVE_LIST_HELPERS_H_
