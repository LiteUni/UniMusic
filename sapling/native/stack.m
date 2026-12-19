#import "list_helpers.h"
#import "motion.h"
#import "pill_strip.h"
#import "sapling_internal.h"

#include <math.h>

#import <objc/runtime.h>

static const void *const kStackFillKey = (const void *)&kStackFillKey;

@interface SaplingStackView : NSStackView
@property(nonatomic, assign) uint64_t pressHandler;
@property(nonatomic, assign) uint64_t doubleClickHandler;
@property(nonatomic, assign) uint64_t hoverHandler;
@property(nonatomic, strong) SaplingReorderController *reorder;
@property(nonatomic, strong) SaplingFluidHoverController *fluidHover;
@property(nonatomic, strong) SaplingPillStripController *pillStrip;
@property(nonatomic, strong) SaplingScrollClipObserver *scrollObserver;
@property(nonatomic, strong) NSTrackingArea *tracking;
@property(nonatomic, assign) NSPoint lastWindowPoint;
@property(nonatomic, assign) NSInteger lastHoverRowIndex;
@end

void SPLDispatchRowClick(NSArray<NSView *> *rows, NSInteger index, NSEvent *event) {
  if (index < 0 || index >= (NSInteger)rows.count) {
    return;
  }
  NSView *row = rows[(NSUInteger)index];
  if ([row isKindOfClass:[SaplingStackView class]]) {
    SaplingStackView *stackRow = (SaplingStackView *)row;
    if (event.clickCount == 2 && stackRow.doubleClickHandler != 0) {
      SPLPostEvent(stackRow.doubleClickHandler, "");
    } else if (stackRow.pressHandler != 0) {
      SPLPostEvent(stackRow.pressHandler, "");
    }
  }
}

@implementation SaplingStackView
- (instancetype)initWithFrame:(NSRect)frameRect {
  self = [super initWithFrame:frameRect];
  if (self != nil) {
    _lastHoverRowIndex = -1;
  }
  return self;
}

- (SaplingReorderController *)ensureReorder {
  if (self.reorder == nil) {
    self.reorder = [[SaplingReorderController alloc] initWithHostView:self];
  }
  return self.reorder;
}

- (SaplingFluidHoverController *)ensureFluidHover {
  if (self.fluidHover == nil) {
    self.fluidHover = [[SaplingFluidHoverController alloc] initWithHostView:self];
  }
  return self.fluidHover;
}

- (SaplingPillStripController *)ensurePillStrip {
  if (self.pillStrip == nil) {
    self.pillStrip = [[SaplingPillStripController alloc] initWithStackView:self];
  }
  return self.pillStrip;
}

- (SaplingScrollClipObserver *)ensureScrollObserver {
  if (self.scrollObserver == nil) {
    __weak SaplingStackView *weakStack = self;
    self.scrollObserver = [[SaplingScrollClipObserver alloc]
        initWithHostView:self
         onBoundsChanged:^{
           SaplingStackView *strong = weakStack;
           if (strong != nil && !strong.reorder.dragging && strong.window != nil &&
               strong.window.isVisible && (strong.fluidHover.enabled || strong.pillStrip.enabled)) {
             NSPoint winPt = strong.window.mouseLocationOutsideOfEventStream;
             strong.lastWindowPoint = winPt;
             NSPoint pt = [strong convertPoint:winPt fromView:nil];
             NSRect vis = strong.visibleRect;
             BOOL insideVisible = !NSIsEmptyRect(vis) && NSPointInRect(pt, vis);
             if (insideVisible) {
               if (strong.fluidHover.enabled &&
                   (strong.fluidHover.pointerInside || strong.window.isKeyWindow)) {
                 [strong updateFluidHoverAtPoint:pt];
               }
               if (strong.pillStrip.enabled &&
                   (strong.pillStrip.pointerInside || strong.window.isKeyWindow)) {
                 [strong updatePillStripHoverAtPoint:pt];
               }
             } else {
               if (strong.fluidHover.enabled && strong.fluidHover.pointerInside) {
                 [strong.fluidHover hideAnimated:YES];
               }
               if (strong.pillStrip.enabled && strong.pillStrip.pointerInside) {
                 [strong.pillStrip handleMouseExit];
               }
             }
           }
         }];
  }
  return self.scrollObserver;
}

- (BOOL)performKeyEquivalent:(NSEvent *)event {
  if ([super performKeyEquivalent:event]) {
    return YES;
  }
  return SPLHandlePerformKeyEquivalent(self, event);
}

- (void)viewDidMoveToSuperview {
  [super viewDidMoveToSuperview];
  if (self.fluidHover.enabled || self.pillStrip.enabled) {
    [[self ensureScrollObserver] attach];
  }
}

- (void)viewDidMoveToWindow {
  [super viewDidMoveToWindow];
  if (self.fluidHover.enabled || self.pillStrip.enabled) {
    [[self ensureScrollObserver] attach];
  }
  if (self.window == nil) {
    [self.reorder resetImmediateWithRows:self.arrangedSubviews];
    [self.fluidHover hideAnimated:NO];
    [self.pillStrip resetImmediate];
  }
}

- (void)viewDidChangeEffectiveAppearance {
  [super viewDidChangeEffectiveAppearance];
  [self.fluidHover refreshColors];
  [self.pillStrip refreshThemeColors];
}

- (NSView *)nearestVisibleRowAtPoint:(NSPoint)pt
                          horizontal:(BOOL)horiz
                            outIndex:(NSInteger *)outIdx {
  NSArray<NSView *> *rows = self.arrangedSubviews;
  NSInteger count = (NSInteger)rows.count;
  if (count == 0) {
    self.lastHoverRowIndex = -1;
    if (outIdx != NULL) {
      *outIdx = -1;
    }
    return nil;
  }
  CGFloat pos = horiz ? pt.x : pt.y;
  NSInteger cached = self.lastHoverRowIndex;
  if (cached >= 0 && cached < count) {
    NSInteger candidates[3] = {cached, cached - 1, cached + 1};
    for (int k = 0; k < 3; k++) {
      NSInteger idx = candidates[k];
      if (idx < 0 || idx >= count) {
        continue;
      }
      NSView *row = rows[(NSUInteger)idx];
      if (row.hidden) {
        continue;
      }
      NSRect f = row.frame;
      CGFloat minEdge = horiz ? NSMinX(f) : NSMinY(f);
      CGFloat maxEdge = horiz ? NSMaxX(f) : NSMaxY(f);
      if (pos >= minEdge && pos <= maxEdge) {
        self.lastHoverRowIndex = idx;
        if (outIdx != NULL) {
          *outIdx = idx;
        }
        return row;
      }
    }
  }
  NSRect vis = self.visibleRect;
  BOOL filterVisible = !NSIsEmptyRect(vis) && NSPointInRect(pt, vis);
  CGFloat visMin = horiz ? (NSMinX(vis) - 64.0) : (NSMinY(vis) - 64.0);
  CGFloat visMax = horiz ? (NSMaxX(vis) + 64.0) : (NSMaxY(vis) + 64.0);
  NSView *best = nil;
  NSInteger bestIdx = -1;
  CGFloat bestDist = CGFLOAT_MAX;
  for (NSInteger i = 0; i < count; i++) {
    NSView *row = rows[(NSUInteger)i];
    if (row.hidden) {
      continue;
    }
    NSRect f = row.frame;
    CGFloat minEdge = horiz ? NSMinX(f) : NSMinY(f);
    CGFloat maxEdge = horiz ? NSMaxX(f) : NSMaxY(f);
    if (filterVisible && (maxEdge < visMin || minEdge > visMax)) {
      continue;
    }
    if (pos >= minEdge && pos <= maxEdge) {
      self.lastHoverRowIndex = i;
      if (outIdx != NULL) {
        *outIdx = i;
      }
      return row;
    }
    CGFloat d = fabs(pos - (horiz ? NSMidX(f) : NSMidY(f)));
    if (d < bestDist) {
      bestDist = d;
      best = row;
      bestIdx = i;
    }
  }
  self.lastHoverRowIndex = bestIdx;
  if (outIdx != NULL) {
    *outIdx = bestIdx;
  }
  return best;
}

- (void)updateFluidHoverAtPoint:(NSPoint)pt {
  if (!self.fluidHover.enabled || self.reorder.dragging) {
    return;
  }
  BOOL horiz = (self.orientation == NSUserInterfaceLayoutOrientationHorizontal);
  NSView *target = [self nearestVisibleRowAtPoint:pt horizontal:horiz outIndex:NULL];
  if (target == nil || NSIsEmptyRect(target.frame)) {
    [self.fluidHover hideAnimated:YES];
    return;
  }
  BOOL changed = target != self.fluidHover.litView;
  [self.fluidHover updateToRect:target.frame snap:NO itemChanged:changed];
  self.fluidHover.litView = target;
}

- (void)updatePillStripHoverAtPoint:(NSPoint)pt {
  if (!self.pillStrip.enabled || self.reorder.dragging) {
    return;
  }
  NSInteger idx = -1;
  NSView *target = [self nearestVisibleRowAtPoint:pt horizontal:YES outIndex:&idx];
  [self.pillStrip updateHoverAtPoint:pt nearestRow:target nearestIdx:idx];
}

- (void)layout {
  [super layout];
  if (self.fluidHover.enabled && self.fluidHover.litView != nil) {
    NSView *lit = self.fluidHover.litView;
    if ([self.arrangedSubviews containsObject:lit] && !lit.hidden && !self.reorder.dragging) {
      [self.fluidHover snapToRect:lit.frame];
    } else {
      [self.fluidHover hideAnimated:NO];
    }
  }
  [self.pillStrip syncLayout];
}

- (void)updateTrackingAreas {
  [super updateTrackingAreas];
  BOOL wantTracking = (self.hoverHandler != 0 || self.fluidHover.enabled || self.pillStrip.enabled);
  if (!wantTracking && self.tracking != nil) {
    [self removeTrackingArea:self.tracking];
    self.tracking = nil;
    return;
  }
  if (wantTracking && self.tracking == nil) {
    self.tracking = [[NSTrackingArea alloc]
        initWithRect:NSZeroRect
             options:NSTrackingMouseEnteredAndExited | NSTrackingMouseMoved |
                     NSTrackingActiveAlways | NSTrackingInVisibleRect
               owner:self
            userInfo:nil];
    [self addTrackingArea:self.tracking];
  }
}

- (void)updateTrackedPoint:(NSPoint)windowPoint {
  self.lastWindowPoint = windowPoint;
  NSPoint pt = [self convertPoint:windowPoint fromView:nil];
  [self updateFluidHoverAtPoint:pt];
  [self updatePillStripHoverAtPoint:pt];
}

- (void)mouseEntered:(NSEvent *)event {
  if (self.hoverHandler != 0) {
    SPLPostEvent(self.hoverHandler, "1");
  }
  [self updateTrackedPoint:event.locationInWindow];
}

- (void)mouseMoved:(NSEvent *)event {
  [self updateTrackedPoint:event.locationInWindow];
}

- (void)mouseExited:(NSEvent *)event {
  (void)event;
  if (self.hoverHandler != 0) {
    SPLPostEvent(self.hoverHandler, "0");
  }
  if (self.fluidHover.enabled) {
    [self.fluidHover hideAnimated:YES];
  }
  [self.pillStrip handleMouseExit];
}

- (NSInteger)rowIndexAtPoint:(NSPoint)pt {
  NSArray<NSView *> *rows = self.arrangedSubviews;
  for (NSUInteger i = 0; i < rows.count; i++) {
    NSRect frame = rows[i].frame;
    if (pt.y >= NSMinY(frame) - 2.0 && pt.y <= NSMaxY(frame) + 2.0) {
      return (NSInteger)i;
    }
  }
  return -1;
}

- (void)mouseDown:(NSEvent *)event {
  // Defer row press/double-click while ancestor vertical stack handles drag reordering
  if (self.reorder.reorderHandler == 0 && SPLViewParentHandlesReorder(self)) {
    [super mouseDown:event];
    return;
  }
  if (self.reorder.reorderHandler != 0) {
    NSPoint pt = [self convertPoint:event.locationInWindow fromView:nil];
    [self.reorder resetImmediateWithRows:self.arrangedSubviews];
    [self.reorder beginAtPoint:pt rowIndex:[self rowIndexAtPoint:pt]];
    return;
  }
  if (event.clickCount == 2 && self.doubleClickHandler != 0) {
    SPLPostEvent(self.doubleClickHandler, "");
  } else if (self.pressHandler != 0) {
    SPLPostEvent(self.pressHandler, "");
  } else {
    [super mouseDown:event];
  }
}

- (void)mouseDragged:(NSEvent *)event {
  if (self.reorder.reorderHandler == 0) {
    [super mouseDragged:event];
    return;
  }
  NSPoint pt = [self convertPoint:event.locationInWindow fromView:nil];
  CGFloat maxY = fmax(0.0, NSHeight(self.bounds) - self.reorder.dragRowHeight);
  CGFloat stride = self.reorder.dragRowHeight + self.spacing;
  [self.reorder updateDragAtPoint:pt
                             rows:self.arrangedSubviews
                             minY:0.0
                             maxY:maxY
                          strideY:stride
                          flipped:self.isFlipped
                        hoverHide:self.fluidHover.layer];
}

- (void)mouseUp:(NSEvent *)event {
  if (self.reorder.reorderHandler == 0) {
    [super mouseUp:event];
    return;
  }
  NSArray<NSView *> *rows = self.arrangedSubviews;
  [self.reorder endDragWithRows:rows resetIterable:rows event:event dispatchFallback:YES];
}
@end

static NSLayoutAttribute StackAlignment(int32_t axis, int32_t alignment) {
  if (axis == 1) {
    switch (alignment) {
      case 1:
        return NSLayoutAttributeCenterX;
      case 2:
        return NSLayoutAttributeTrailing;
      default:
        return NSLayoutAttributeLeading;
    }
  }
  switch (alignment) {
    case 0:
      return NSLayoutAttributeTop;
    case 2:
      return NSLayoutAttributeBottom;
    default:
      return NSLayoutAttributeCenterY;
  }
}

int64_t SPLStackCreate(int32_t axis, double spacing, int32_t alignment, double padTop,
                       double padRight, double padBottom, double padLeft) {
  SaplingStackView *stack = [[SaplingStackView alloc] init];
  stack.translatesAutoresizingMaskIntoConstraints = NO;
  stack.orientation = axis == 1 ? NSUserInterfaceLayoutOrientationVertical
                                : NSUserInterfaceLayoutOrientationHorizontal;
  stack.spacing = spacing;
  stack.edgeInsets = NSEdgeInsetsMake(padTop, padLeft, padBottom, padRight);
  if (alignment == 3) {
    stack.alignment = axis == 1 ? NSLayoutAttributeLeading : NSLayoutAttributeCenterY;
    stack.distribution = NSStackViewDistributionFill;
    objc_setAssociatedObject(stack, kStackFillKey, @YES, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  } else {
    stack.alignment = StackAlignment(axis, alignment);
  }
  return SPLPutHandle(stack);
}

void SPLStackEnableFluidHover(int64_t stackHandle, double cornerRadius) {
  id obj = SPLGetHandle(stackHandle);
  if (![obj isKindOfClass:[SaplingStackView class]]) {
    return;
  }
  SaplingStackView *stack = (SaplingStackView *)obj;
  [[stack ensureFluidHover] enableWithCornerRadius:cornerRadius];
  [[stack ensureScrollObserver] attach];
  [stack updateTrackingAreas];
}

void SPLStackSetPillStrip(int64_t stackHandle, int32_t selectedIndex, double cornerRadius) {
  id obj = SPLGetHandle(stackHandle);
  if (![obj isKindOfClass:[SaplingStackView class]]) {
    return;
  }
  SaplingStackView *stack = (SaplingStackView *)obj;
  [[stack ensurePillStrip] configureSelectedIndex:selectedIndex cornerRadius:cornerRadius];
  [[stack ensureScrollObserver] attach];
}

void SPLStackSetChildren(int64_t stackHandle, const int64_t *childHandles, int64_t count) {
  id obj = SPLGetHandle(stackHandle);
  if (![obj isKindOfClass:[SaplingStackView class]]) {
    return;
  }
  @autoreleasepool {
    SaplingStackView *stack = (SaplingStackView *)obj;
    BOOL fill = [objc_getAssociatedObject(stack, kStackFillKey) boolValue];

    NSMutableArray<NSView *> *desired =
        [NSMutableArray arrayWithCapacity:(NSUInteger)(count > 0 ? count : 0)];
    if (count > 0 && childHandles != NULL) {
      for (int64_t i = 0; i < count; i++) {
        NSView *v = SPLResolveView(childHandles[i]);
        if (v != nil) {
          v.translatesAutoresizingMaskIntoConstraints = NO;
          [desired addObject:v];
        }
      }
    }

    NSArray<NSView *> *current = stack.arrangedSubviews;
    if (current.count == desired.count) {
      BOOL identical = YES;
      for (NSUInteger i = 0; i < desired.count; i++) {
        if (current[i] != desired[i]) {
          identical = NO;
          break;
        }
      }
      if (identical) {
        return;
      }
    }

    stack.lastHoverRowIndex = -1;
    [stack.reorder resetImmediateWithRows:current];

    NSHashTable<NSView *> *desiredSet =
        [NSHashTable hashTableWithOptions:NSPointerFunctionsObjectPointerPersonality |
                                          NSPointerFunctionsOpaqueMemory];
    for (NSView *v in desired) {
      [desiredSet addObject:v];
    }

    NSHashTable<NSView *> *liveSet =
        [NSHashTable hashTableWithOptions:NSPointerFunctionsObjectPointerPersonality |
                                          NSPointerFunctionsOpaqueMemory];
    for (NSView *existing in current) {
      if (![desiredSet containsObject:existing]) {
        [stack removeArrangedSubview:existing];
        [existing removeFromSuperview];
      } else {
        [liveSet addObject:existing];
      }
    }

    for (NSUInteger idx = 0; idx < desired.count; idx++) {
      NSView *target = desired[idx];
      NSArray<NSView *> *arranged = stack.arrangedSubviews;
      if (idx < arranged.count && arranged[idx] == target) {
        continue;
      }
      BOOL alreadyInStack = (target.superview == stack);
      if ([liveSet containsObject:target]) {
        [stack removeArrangedSubview:target];
      } else {
        [liveSet addObject:target];
      }
      [stack insertArrangedSubview:target atIndex:(NSInteger)idx];
      if (fill && stack.orientation == NSUserInterfaceLayoutOrientationVertical &&
          !alreadyInStack) {
        NSLayoutConstraint *lead =
            [target.leadingAnchor constraintEqualToAnchor:stack.leadingAnchor
                                                 constant:stack.edgeInsets.left];
        NSLayoutConstraint *trail =
            [target.trailingAnchor constraintEqualToAnchor:stack.trailingAnchor
                                                  constant:-stack.edgeInsets.right];
        lead.priority = NSLayoutPriorityDefaultHigh;
        trail.priority = NSLayoutPriorityDefaultHigh;
        lead.active = YES;
        trail.active = YES;
      }
    }
  }
}

void SPLResetStackHover(NSView *view) {
  if (![view isKindOfClass:[SaplingStackView class]]) {
    return;
  }
  SaplingStackView *stack = (SaplingStackView *)view;
  [stack.fluidHover hideAnimated:NO];
  [stack.pillStrip resetImmediate];
}

BOOL SPLInternalConfigureStackHandlers(NSView *view, int32_t kind, uint64_t handler);
BOOL SPLInternalConfigureStackHandlers(NSView *view, int32_t kind, uint64_t handler) {
  if (![view isKindOfClass:[SaplingStackView class]]) {
    return NO;
  }
  SaplingStackView *stack = (SaplingStackView *)view;
  if (kind == 0) {
    stack.pressHandler = handler;
  } else if (kind == 1) {
    stack.doubleClickHandler = handler;
  } else if (kind == 2) {
    stack.hoverHandler = handler;
    [stack updateTrackingAreas];
  } else if (kind == 3) {
    if (handler != 0 || stack.reorder != nil) {
      SaplingReorderController *reorder = [stack ensureReorder];
      reorder.reorderHandler = handler;
      [reorder resetImmediateWithRows:stack.arrangedSubviews];
    }
  }
  return YES;
}
